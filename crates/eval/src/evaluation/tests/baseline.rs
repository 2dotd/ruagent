//! Port of `baseline_test.go`.

use ruagent_runtime::session::Session;

use super::support::Buf;
use crate::evaluation::baseline::{metrics_of_summary, result_passed};
use crate::evaluation::save::populate_eval_result;
use crate::evaluation::scoring::compute_summary;
use crate::evaluation::*;

fn titled(title: &str) -> Option<EvalSession> {
    Some(EvalSession::new(Session::new().with_title(title)))
}

fn size_result(title: &str, pass: bool) -> CaseResult {
    CaseResult {
        input_path: format!("{title}.json"),
        title: title.into(),
        size_expected: "medium".into(),
        size: if pass { "medium" } else { "short" }.into(),
        session: titled(title),
        ..Default::default()
    }
}

fn tool_result(title: &str, score: f64) -> CaseResult {
    CaseResult {
        input_path: format!("{title}.json"),
        title: title.into(),
        tool_calls_expected: 1.0,
        tool_calls_score: score,
        session: titled(title),
        ..Default::default()
    }
}

fn assertion_only_result(title: &str, pass: bool) -> CaseResult {
    CaseResult {
        input_path: format!("{title}.json"),
        title: title.into(),
        assertions_total: 1,
        assertions_passed: usize::from(pass),
        assertion_results: vec![AssertionResult {
            name: "check".into(),
            kind: "contains".into(),
            passed: pass,
            reason: "reason".into(),
        }],
        session: titled(title),
        ..Default::default()
    }
}

fn new_run(results: Vec<CaseResult>) -> EvalRun {
    let summary = compute_summary(&results);
    EvalRun {
        name: "run".into(),
        results,
        summary,
        ..Default::default()
    }
}

/// Writes a run exactly as the eval command does and reads it back.
fn save_and_load(mut run: EvalRun) -> Baseline {
    for r in &mut run.results {
        populate_eval_result(r);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = save_run_sessions_json(&mut run, dir.path()).unwrap();
    load_baseline(path).unwrap()
}

fn delta<'a>(c: &'a Comparison, name: &str) -> Option<&'a MetricDelta> {
    c.deltas.iter().find(|d| d.name == name)
}

#[test]
fn test_load_baseline_reads_what_the_eval_command_writes() {
    let mut run = new_run(vec![size_result("a", true), size_result("b", false)]);
    let dir = tempfile::tempdir().unwrap();
    let path = save_run_sessions_json(&mut run, dir.path()).unwrap();
    let baseline = load_baseline(path).unwrap();
    assert_eq!(baseline.summary.total_evals, 2);
    assert_eq!(
        baseline.passed,
        [("a".to_string(), true), ("b".to_string(), false)].into()
    );
}

#[test]
fn test_load_baseline_rejects_a_file_that_is_not_an_eval_run() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("not-a-run.json");
    std::fs::write(&path, r#"{"name":"not-an-eval-run"}"#).unwrap();
    let err = load_baseline(&path).unwrap_err();
    assert!(err.is(&|e| matches!(e, Error::NoBaselineEvals)), "{err}");
    assert!(err.to_string().starts_with("baseline contains no evaluations: "));
}

#[test]
fn test_load_baseline_errors() {
    let dir = tempfile::tempdir().unwrap();
    let err = load_baseline(dir.path().join("missing.json")).unwrap_err();
    assert!(err.to_string().contains("reading baseline"), "{err}");

    let bad = dir.path().join("bad.json");
    std::fs::write(&bad, "{not json").unwrap();
    let err = load_baseline(&bad).unwrap_err();
    assert!(err.to_string().contains("parsing baseline"), "{err}");
}

#[test]
fn test_compare_rejects_an_empty_current_run() {
    let baseline = save_and_load(new_run(vec![size_result("a", true)]));
    let err = compare(Some(&baseline), Some(&new_run(vec![])), 0.0).unwrap_err();
    assert!(matches!(err, Error::NoCurrentEvals));
    let err = compare(Some(&baseline), None, 0.0).unwrap_err();
    assert!(matches!(err, Error::NoCurrentEvals));
}

#[test]
fn test_compare_rejects_a_nil_baseline() {
    let err = compare(None, Some(&new_run(vec![size_result("a", true)])), 0.0).unwrap_err();
    assert!(matches!(err, Error::NoBaselineEvals));
}

#[test]
fn test_compare_no_change_is_not_a_regression() {
    let baseline = save_and_load(new_run(vec![size_result("a", true), size_result("b", true)]));
    let got = compare(
        Some(&baseline),
        Some(&new_run(vec![size_result("a", true), size_result("b", true)])),
        0.0,
    )
    .unwrap();
    assert!(!got.regressed);
    assert!(got.changes.is_empty());
}

#[test]
fn test_compare_quality_drop_regresses() {
    let baseline = save_and_load(new_run(vec![size_result("a", true), size_result("b", true)]));
    let got = compare(
        Some(&baseline),
        Some(&new_run(vec![size_result("a", true), size_result("b", false)])),
        0.0,
    )
    .unwrap();
    assert!(got.regressed);
    let d = delta(&got, "size pass rate").unwrap();
    assert!(d.regressed);
    assert!((d.delta - -0.5).abs() < 1e-9);
}

#[test]
fn test_result_passed_matches_check_results() {
    let cases = [
        CaseResult { title: "none".into(), ..Default::default() },
        CaseResult { title: "err".into(), error: "boom".into(), ..Default::default() },
        CaseResult { title: "size-ok".into(), size_expected: "short".into(), size: "short".into(), ..Default::default() },
        CaseResult { title: "size-bad".into(), size_expected: "short".into(), size: "long".into(), ..Default::default() },
        CaseResult { title: "tool-perfect".into(), tool_calls_expected: 0.8, tool_calls_score: 1.0, ..Default::default() },
        CaseResult { title: "tool-short".into(), tool_calls_expected: 0.8, tool_calls_score: 0.9, ..Default::default() },
        CaseResult { title: "rel-ok".into(), relevance_expected: 2.0, relevance_passed: 2.0, ..Default::default() },
        CaseResult { title: "rel-bad".into(), relevance_expected: 2.0, relevance_passed: 1.0, ..Default::default() },
    ];
    for r in cases {
        let (_, failures) = r.check_results();
        assert_eq!(failures.is_empty(), result_passed(&r), "{} failures={failures:?}", r.title);
    }
}

#[test]
fn test_compare_tool_score_drop_below_one_is_a_regression() {
    let baseline = save_and_load(new_run(vec![tool_result("a", 1.0)]));
    let got = compare(Some(&baseline), Some(&new_run(vec![tool_result("a", 0.9)])), 0.2).unwrap();
    assert_eq!(got.changes.len(), 1);
    assert_eq!(got.changes[0].was, "pass");
    assert_eq!(got.changes[0].now, "fail");
    assert!(got.regressed, "a printed pass → fail must gate even inside the tolerance");
}

#[test]
fn test_compare_tolerance_absorbs_small_drops() {
    let baseline = save_and_load(new_run(vec![tool_result("a", 1.0), tool_result("b", 1.0)]));
    let current = new_run(vec![tool_result("a", 1.0), tool_result("b", 1.0)]);
    let got = compare(Some(&baseline), Some(&current), 0.0).unwrap();
    assert!(!got.regressed);

    let got = compare(
        Some(&baseline),
        Some(&new_run(vec![tool_result("a", 1.0), tool_result("b", 0.99)])),
        MAX_TOLERANCE,
    )
    .unwrap();
    assert!(got.regressed);
}

#[test]
fn test_compare_improvement_is_not_a_regression() {
    let baseline = save_and_load(new_run(vec![size_result("a", false), size_result("b", false)]));
    let got = compare(
        Some(&baseline),
        Some(&new_run(vec![size_result("a", true), size_result("b", true)])),
        0.0,
    )
    .unwrap();
    assert!(!got.regressed);
    assert!(got.changes.iter().all(|c| !c.regressed), "fail → pass must never gate");
}

#[test]
fn test_compare_failure_rate_climb_regresses() {
    let baseline = save_and_load(new_run(vec![size_result("a", true), size_result("b", true)]));
    let current = new_run(vec![
        size_result("a", true),
        CaseResult {
            input_path: "b.json".into(),
            title: "b".into(),
            error: "boom".into(),
            session: titled("b"),
            ..Default::default()
        },
    ]);
    assert!(compare(Some(&baseline), Some(&current), 0.0).unwrap().regressed);
}

#[test]
fn test_compare_cost_is_informational_only() {
    let costed = |cost| CaseResult {
        input_path: "a.json".into(),
        title: "a".into(),
        cost,
        session: titled("a"),
        ..Default::default()
    };
    let baseline = save_and_load(new_run(vec![costed(0.01)]));
    let got = compare(Some(&baseline), Some(&new_run(vec![costed(100.0)])), 0.0).unwrap();
    assert!(!got.regressed, "a cost increase alone must not fail the gate");
    let cost = delta(&got, "total cost").unwrap();
    assert!(cost.informational);
    assert!((cost.delta - 99.99).abs() < 1e-6);
}

#[test]
fn test_compare_added_and_removed_evals_do_not_gate_on_their_own() {
    let baseline = save_and_load(new_run(vec![size_result("a", true), size_result("gone", true)]));
    let got = compare(
        Some(&baseline),
        Some(&new_run(vec![size_result("a", true), size_result("new", true)])),
        0.0,
    )
    .unwrap();
    let by_key = |k: &str| got.changes.iter().find(|c| c.eval == k).cloned().unwrap();
    assert!(!by_key("gone").regressed, "a removed eval is a suite change");
    assert_eq!((by_key("gone").was.as_str(), by_key("gone").now.as_str()), ("pass", "absent"));
    assert!(!by_key("new").regressed, "an added eval is a suite change");
    assert!(!got.regressed);
}

#[test]
fn test_compare_added_failing_eval_gates_via_the_aggregate_rate() {
    let baseline = save_and_load(new_run(vec![size_result("a", true)]));
    let got = compare(
        Some(&baseline),
        Some(&new_run(vec![size_result("a", true), size_result("new", false)])),
        0.0,
    )
    .unwrap();
    assert!(got.regressed, "size pass rate fell 1.00 → 0.50");
}

#[test]
fn test_compare_repeated_eval_collapses_pessimistically() {
    let baseline = save_and_load(new_run(vec![size_result("a", true)]));
    let got = compare(
        Some(&baseline),
        Some(&new_run(vec![size_result("a", true), size_result("a", false)])),
        0.0,
    )
    .unwrap();
    assert_eq!(got.changes.len(), 1);
    assert_eq!(got.changes[0].was, "pass");
    assert_eq!(got.changes[0].now, "fail");
    assert!(got.changes[0].regressed);
}

#[test]
fn test_compare_regressions_are_listed_first() {
    let baseline = save_and_load(new_run(vec![size_result("aaa", true), size_result("zzz", true)]));
    let got = compare(
        Some(&baseline),
        Some(&new_run(vec![
            size_result("aaa", true),
            size_result("zzz", false),
            size_result("bbb", true),
        ])),
        0.0,
    )
    .unwrap();
    assert_eq!(got.changes[0].eval, "zzz", "the regression must lead");
    assert!(got.changes[0].regressed);
}

#[test]
fn test_metrics_of_absent_metrics_are_flagged_not_zero() {
    let got = metrics_of(Some(&new_run(vec![CaseResult {
        input_path: "a".into(),
        title: "a".into(),
        ..Default::default()
    }])));
    assert!(!got.has_sizes && !got.has_tools && !got.has_relevance);
    assert_eq!(got.size_pass_rate, 0.0);
    assert_eq!(metrics_of(None), Metrics::default());
}

#[test]
fn test_print_comparison() {
    // regression
    let baseline = save_and_load(new_run(vec![size_result("a", true)]));
    let c = compare(Some(&baseline), Some(&new_run(vec![size_result("a", false)])), 0.0).unwrap();
    let buf = Buf::new();
    print_comparison(&buf, &c);
    let out = buf.text();
    assert!(out.contains("Regression against baseline"));
    assert!(out.contains("size pass rate"));
    assert!(out.contains("! "), "regressed rows are marked");
    assert!(out.contains("pass → fail"));

    // clean
    let baseline = save_and_load(new_run(vec![size_result("a", true)]));
    let c = compare(Some(&baseline), Some(&new_run(vec![size_result("a", true)])), 0.0).unwrap();
    let buf = Buf::new();
    print_comparison(&buf, &c);
    assert!(buf.text().contains("No regression against baseline"));
}

#[test]
fn print_comparison_matches_go_layout() {
    let c = Comparison {
        tolerance: 0.05,
        deltas: vec![
            MetricDelta { name: "size pass rate".into(), baseline: 1.0, current: 0.5, delta: -0.5, regressed: true, informational: false },
            MetricDelta { name: "total cost".into(), baseline: 0.0, current: 0.25, delta: 0.25, regressed: false, informational: true },
        ],
        changes: vec![EvalChange { eval: "a".into(), was: "pass".into(), now: "fail".into(), regressed: true }],
        regressed: true,
        ..Default::default()
    };
    let buf = Buf::new();
    print_comparison(&buf, &c);
    assert_eq!(
        buf.text(),
        "\nBaseline comparison (tolerance 0.050)\n\
         METRIC            BASELINE  CURRENT  DELTA   \n\
         ! size pass rate  1.000     0.500    -0.500  \n\
         · total cost      0.000     0.250    +0.250  \n\
         \nChanged evaluations\n\
         ! a  pass → fail  \n\
         \n❌ Regression against baseline\n"
    );
}

#[test]
fn test_comparison_is_json_serializable() {
    let baseline = save_and_load(new_run(vec![size_result("a", true)]));
    let c = compare(Some(&baseline), Some(&new_run(vec![size_result("a", false)])), 0.05).unwrap();
    let data = serde_json::to_string(&c).unwrap();
    let round: Comparison = serde_json::from_str(&data).unwrap();
    assert!(round.regressed);
    assert!((round.tolerance - 0.05).abs() < 1e-9);
    assert_eq!(round, c);
    // Go field order of Metrics.
    let v: serde_json::Value = serde_json::from_str(&data).unwrap();
    let keys: Vec<_> = v["baseline"].as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        keys,
        [
            "total_evals", "failed_evals", "failure_rate", "size_pass_rate", "has_sizes",
            "tools_f1_mean", "has_tools", "relevance_rate", "has_relevance", "assertion_rate",
            "has_assertions", "has_repeat", "total_cost"
        ]
    );
}

#[test]
fn test_compare_assertion_rate_drop_regresses() {
    let baseline = save_and_load(new_run(vec![
        assertion_only_result("a", true),
        assertion_only_result("b", true),
    ]));
    let got = compare(
        Some(&baseline),
        Some(&new_run(vec![
            assertion_only_result("a", true),
            assertion_only_result("b", false),
        ])),
        0.0,
    )
    .unwrap();
    assert!(got.regressed);
    assert!(delta(&got, "assertion rate").unwrap().regressed);
}

#[test]
fn test_compare_assertion_rate_no_drop_is_clean() {
    let baseline = save_and_load(new_run(vec![assertion_only_result("a", true)]));
    let got = compare(Some(&baseline), Some(&new_run(vec![assertion_only_result("a", true)])), 0.0).unwrap();
    assert!(!got.regressed);
}

#[test]
fn test_metrics_of_assertions_flag() {
    let got = metrics_of(Some(&new_run(vec![assertion_only_result("a", true)])));
    assert!(got.has_assertions);
    assert!((got.assertion_rate - 1.0).abs() < 1e-9);
    assert!(!metrics_of(Some(&new_run(vec![size_result("a", true)]))).has_assertions);
}

#[test]
fn test_metrics_of_repeat_metrics_populated() {
    let mut run = new_run(vec![size_result("a", true), size_result("a", true)]);
    run.summary.repeat_metrics = Some(RepeatMetrics { k: 2, pass_k: 1.0, hat_k: 1.0, total: 1, evals: vec![] });
    let got = metrics_of_summary(&run.summary);
    assert!(got.has_repeat);
    assert_eq!(got.repeat_k, 2);
    assert!((got.pass_k - 1.0).abs() < 1e-9);
}

#[test]
fn test_compare_pass_k_is_informational() {
    let mut base_run = new_run(vec![size_result("a", true), size_result("a", true)]);
    base_run.summary.repeat_metrics = Some(RepeatMetrics { k: 2, pass_k: 1.0, hat_k: 1.0, total: 1, evals: vec![] });
    let baseline = save_and_load(base_run);
    let mut cur_run = new_run(vec![size_result("a", true), size_result("a", false)]);
    cur_run.summary.repeat_metrics = Some(RepeatMetrics { k: 2, pass_k: 1.0, hat_k: 0.0, total: 1, evals: vec![] });
    let got = compare(Some(&baseline), Some(&cur_run), 0.0).unwrap();
    for d in &got.deltas {
        if d.name == "pass@2" || d.name == "pass^2" {
            assert!(d.informational, "{} must be informational", d.name);
        }
    }
}

#[test]
fn compare_with_nothing_comparable_errors() {
    let baseline = Baseline {
        name: "b".into(),
        passed: [("other".to_string(), true)].into(),
        ..Default::default()
    };
    let err = compare(Some(&baseline), Some(&new_run(vec![size_result("a", true)])), 0.0).unwrap_err();
    assert!(matches!(err, Error::NothingComparable));
}

#[test]
fn compare_clamps_negative_tolerance_and_prefers_input_id() {
    let mut r = size_result("a", true);
    r.session.as_mut().unwrap().input_id = "id-1".into();
    let baseline = save_and_load(new_run(vec![r.clone()]));
    assert!(baseline.passed.contains_key("id-1"));
    let got = compare(Some(&baseline), Some(&new_run(vec![r])), -1.0).unwrap();
    assert_eq!(got.tolerance, 0.0);
    assert!(got.changes.is_empty());
}
