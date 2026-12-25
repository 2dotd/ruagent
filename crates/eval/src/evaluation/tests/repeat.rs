//! Port of `repeat_test.go`.

use std::time::Duration;

use super::support::*;
use crate::evaluation::repeat::{compute_repeat_cost, compute_repeat_diagnostics, print_repeat_diagnostics};
use crate::evaluation::scoring::{compute_repeat_metrics, compute_summary, print_summary};
use crate::evaluation::*;

fn r(path: &str, title: &str, cost: f64) -> CaseResult {
    CaseResult { input_path: path.into(), title: title.into(), cost, ..Default::default() }
}

fn failed_size(mut c: CaseResult) -> CaseResult {
    c.size_expected = "M".into();
    c.size = "S".into();
    c
}

fn errored(mut c: CaseResult) -> CaseResult {
    c.error = "boom".into();
    c
}

#[test]
fn test_compute_repeat_diagnostics() {
    let mut results = vec![
        r("stable.json", "Same title #1", 0.01),
        r("stable.json", "Same title #2", 0.01),
        r("stable.json", "Same title #3", 0.01),
        r("flaky.json", "Same title #1", 0.01),
        failed_size(r("flaky.json", "Same title #2", 0.02)),
        r("flaky.json", "Same title #3", 0.09),
        errored(r("failing.json", "Fails #1", 0.0)),
        errored(r("failing.json", "Fails #2", 0.0)),
        errored(r("failing.json", "Fails #3", 0.0)),
        r("partial.json", "Partial #1", 0.0),
        CaseResult::default(),
    ];
    let original = results.clone();
    let evals = compute_repeat_diagnostics(&results, 3);
    assert_eq!(evals.len(), 4);
    assert_eq!(results, original, "diagnostics must not reorder or modify results");

    let flaky = &evals[0];
    assert_eq!((flaky.input_path.as_str(), flaky.status.as_str()), ("flaky.json", "flaky"));
    assert_eq!((flaky.passed, flaky.total, flaky.errors), (2, 3, 0));
    assert_eq!(flaky.failed_runs, ["Same title #2"]);
    let cost = flaky.cost.as_ref().unwrap();
    assert_eq!(cost.samples, 3);
    assert!((cost.median - 0.02).abs() < 1e-9);
    assert!((cost.min - 0.01).abs() < 1e-9);
    assert!((cost.max - 0.09).abs() < 1e-9);
    assert_eq!(cost.outliers, [RepeatCostOutlier { title: "Same title #3".into(), cost: 0.09 }]);

    let failing = &evals[1];
    assert_eq!(failing.status, "failing");
    assert_eq!((failing.passed, failing.errors), (0, 3));
    assert!(failing.cost.is_none());
    assert_eq!(failing.failed_runs, ["Fails #1", "Fails #2", "Fails #3"]);

    let partial = &evals[2];
    assert_eq!(partial.status, "incomplete");
    assert_eq!((partial.passed, partial.total), (1, 1));
    assert_eq!(evals[3].status, "stable");

    results.reverse();
    assert_eq!(evals, compute_repeat_diagnostics(&results, 3), "output must be deterministic");
}

#[test]
fn test_compute_repeat_cost() {
    for (name, costs, median, outlier) in [
        ("one sample", vec![0.01], 0.01, false),
        ("two samples", vec![0.01, 0.09], 0.05, false),
        ("even median", vec![0.01, 0.02, 0.03, 0.09], 0.025, true),
        ("at threshold", vec![0.01, 0.01, 0.02], 0.01, false),
        ("above threshold", vec![0.01, 0.01, 0.021], 0.01, true),
        ("zero costs", vec![0.0, 0.0, 0.0], 0.0, false),
        ("zero median", vec![0.0, 0.0, 0.09], 0.0, false),
    ] {
        let runs: Vec<CaseResult> = costs.iter().map(|c| r("", "", *c)).collect();
        let m = compute_repeat_cost(runs.iter().collect()).unwrap();
        assert!((m.median - median).abs() < 1e-9, "{name}");
        assert_eq!(m.samples, costs.len(), "{name}");
        assert_eq!(!m.outliers.is_empty(), outlier, "{name}");
    }
    assert!(compute_repeat_cost(Vec::new()).is_none());
}

#[test]
fn test_repeat_diagnostics_execution_errors() {
    let mut expensive = r("a.json", "A #2", 100.0);
    expensive.error = "judge failed".into();
    let m = compute_repeat_metrics(&[r("a.json", "A #1", 0.01), expensive, r("a.json", "A #3", 0.01)], 3).unwrap();
    assert_eq!(m.evals.len(), 1);
    let e = &m.evals[0];
    assert_eq!(e.status, "flaky");
    assert_eq!((e.passed, e.errors), (2, 1));
    assert_eq!(e.failed_runs, ["A #2"]);
    let cost = e.cost.as_ref().unwrap();
    assert_eq!(cost.samples, 2);
    assert!((cost.max - 0.01).abs() < 1e-9);
    assert!(cost.outliers.is_empty());
}

#[test]
fn test_repeat_diagnostics_ordering() {
    let evals = compute_repeat_diagnostics(&[r("z.json", "", 0.0), r("a.json", "", 0.0), r("z.json", "", 0.0), r("a.json", "", 0.0)], 2);
    assert_eq!(evals.len(), 2);
    assert_eq!(evals[0].input_path, "a.json");
    assert_eq!(evals[1].input_path, "z.json");
    assert!(compute_repeat_diagnostics(&[CaseResult::default()], 3).is_empty());
}

#[test]
fn test_print_repeat_diagnostics() {
    let results = vec![
        r("a.json", "A #1", 0.01),
        failed_size(r("a.json", "A #2", 0.01)),
        r("a.json", "A #3", 0.09),
        errored(r("b.json", "B #1", 0.0)),
        errored(r("b.json", "B #2", 0.0)),
        errored(r("b.json", "B #3", 0.0)),
    ];
    let mut summary = compute_summary(&results);
    summary.repeat_metrics = compute_repeat_metrics(&results, 3);
    let buf = Buf::new();
    print_summary(&buf, &summary, Duration::from_secs(60));
    let out = buf.text();
    for want in [
        "pass@3: 50.0%",
        "pass^3: 0.0%",
        "Stability: 0 stable, 1 flaky, 1 failing, 0 incomplete",
        "2/3",
        "$0.010000 [$0.010000, $0.090000] (n=3)",
        "n/a",
        "Failed repetitions (a.json): A #2",
        "Cost outliers (>2x per-eval median; at least 3 non-error runs):",
        "A #3 (a.json): $0.090000 (9.0x median)",
        "Total Cost: $0.110000",
    ] {
        assert!(out.contains(want), "missing {want:?} in\n{out}");
    }
    // tabwriter alignment (minwidth 2, padding 2) like Go.
    assert!(out.contains(
        "  EVAL    STATUS   PASSED  ERRORS  COST MEDIAN [MIN, MAX]                  \n  \
         a.json  flaky    2/3     0       $0.010000 [$0.010000, $0.090000] (n=3)  \n  \
         b.json  failing  0/3     3       n/a                                     \n"
    ), "{out}");
}

#[test]
fn test_print_repeat_diagnostics_no_outliers() {
    let buf = Buf::new();
    print_repeat_diagnostics(&buf, &compute_repeat_diagnostics(&[r("a.json", "", 0.01), r("a.json", "", 0.01)], 2));
    let out = buf.text();
    assert!(out.contains("1 stable, 0 flaky, 0 failing, 0 incomplete"));
    assert!(!out.contains("Cost outliers"));
    assert!(!out.contains("Failed repetitions"));

    let buf = Buf::new();
    print_repeat_diagnostics(&buf, &[]);
    assert!(buf.text().is_empty());
}

#[test]
fn test_repeat_diagnostics_saved_json() {
    let mut err = r("a.json", "A #2", 0.0);
    err.error = "boom".into();
    let mut run = EvalRun { name: "repeat-test".into(), results: vec![r("a.json", "A #1", 0.0), err], ..Default::default() };
    run.summary = compute_summary(&run.results);
    run.summary.repeat_metrics = compute_repeat_metrics(&run.results, 2);
    let dir = tempfile::tempdir().unwrap();
    let path = save_run_sessions_json(&mut run, dir.path()).unwrap();
    let data = std::fs::read_to_string(path).unwrap();
    let saved: RunOutput = serde_json::from_str(&data).unwrap();
    assert_eq!(saved.summary.repeat_metrics, run.summary.repeat_metrics);
    assert!(data.contains(r#""failed_runs""#));
    assert!(data.contains(r#""sessions": null"#), "Go nil slice encoding");
}
