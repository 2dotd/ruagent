//! Port of `pkg/evaluation/scoring.go`.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use super::gofmt::{duration_string, round_duration};
use super::repeat::{compute_repeat_diagnostics, print_repeat_diagnostics};
use super::types::{CaseResult, RepeatMetrics, Summary};
use super::writer::Writer;

/// Size thresholds for response classification (half-open byte ranges).
const SIZE_RANGES: [(&str, usize, usize); 4] = [
    ("S", 0, 500),
    ("M", 500, 1500),
    ("L", 1500, 5000),
    ("XL", 5000, 999_999_999),
];

/// Go `getResponseSize`: classifies a response by byte length.
pub(crate) fn get_response_size(response: &str) -> String {
    let len = response.len();
    SIZE_RANGES
        .iter()
        .find(|(_, lo, hi)| len >= *lo && len < *hi)
        .map_or("XL", |(label, _, _)| label)
        .to_string()
}

/// Go `toolCallF1Score`: F1 between expected and actual tool call names.
pub(crate) fn tool_call_f1_score(expected: &[String], actual: &[String]) -> f64 {
    if expected.is_empty() && actual.is_empty() {
        return 1.0;
    }
    if expected.is_empty() || actual.is_empty() {
        return 0.0;
    }
    let expected_counts = count_strings(expected);
    let actual_counts = count_strings(actual);
    let true_positives: usize = expected_counts
        .iter()
        .filter_map(|(name, e)| actual_counts.get(name).map(|a| (*e).min(*a)))
        .sum();
    let precision = true_positives as f64 / actual.len() as f64;
    let recall = true_positives as f64 / expected.len() as f64;
    if precision + recall == 0.0 {
        return 0.0;
    }
    2.0 * (precision * recall) / (precision + recall)
}

fn count_strings(strs: &[String]) -> HashMap<&str, usize> {
    let mut counts = HashMap::new();
    for s in strs {
        *counts.entry(s.as_str()).or_insert(0) += 1;
    }
    counts
}

pub(crate) fn compute_summary(results: &[CaseResult]) -> Summary {
    let mut s = Summary {
        total_evals: results.len(),
        ..Default::default()
    };
    for r in results {
        s.total_cost += r.cost;
        if !r.error.is_empty() {
            s.failed_evals += 1;
            continue;
        }
        if !r.size_expected.is_empty() {
            s.sizes_total += 1;
            if r.size_expected == r.size {
                s.sizes_passed += 1;
            }
        }
        if r.tool_calls_expected > 0.0 {
            s.tools_f1_sum += r.tool_calls_score;
            s.tools_count += 1;
        }
        s.relevance_total += r.relevance_expected;
        s.relevance_passed += r.relevance_passed;
        s.assertions_total += r.assertions_total;
        s.assertions_passed += r.assertions_passed;
    }
    s
}

/// Go `printSummary`.
pub(crate) fn print_summary(out: &dyn Writer, summary: &Summary, duration: Duration) {
    out.write_str("\n");
    if summary.failed_evals > 0 {
        out.write_str(&format!(
            "❌         Errors: {}/{} evaluations failed\n",
            summary.failed_evals, summary.total_evals
        ));
    }
    print_metric(out, "Sizes", summary.sizes_passed, summary.sizes_total);
    print_f1_score(out, "Tool Calls", summary.tools_f1_sum, summary.tools_count);
    print_metric(
        out,
        "Relevance",
        summary.relevance_passed as usize,
        summary.relevance_total as usize,
    );
    print_metric(
        out,
        "Assertions",
        summary.assertions_passed,
        summary.assertions_total,
    );

    if let Some(rm) = &summary.repeat_metrics {
        out.write_str(&format!(
            "\n  Repeat metrics (k={}, {} unique evals):\n",
            rm.k, rm.total
        ));
        out.write_str(&format!(
            "   pass@{}: {:.1}% (passed at least once)\n",
            rm.k,
            rm.pass_k * 100.0
        ));
        out.write_str(&format!(
            "   pass^{}: {:.1}% (passed every time)\n",
            rm.k,
            rm.hat_k * 100.0
        ));
        print_repeat_diagnostics(out, &rm.evals);
    }

    out.write_str(&format!("\nTotal Cost: ${:.6}\n", summary.total_cost));
    out.write_str(&format!(
        "Total Time: {}\n",
        duration_string(round_duration(duration, Duration::from_secs(1)))
    ));
}

fn print_metric(out: &dyn Writer, label: &str, passed: usize, total: usize) {
    if total == 0 {
        return;
    }
    let ratio = passed as f64 / total as f64;
    out.write_str(&format!(
        "{} {label:>14}: {passed}/{total} passed ({:.1}%)\n",
        status_icon(ratio),
        ratio * 100.0
    ));
}

fn print_f1_score(out: &dyn Writer, label: &str, f1_sum: f64, count: usize) {
    if count == 0 {
        return;
    }
    let avg = f1_sum / count as f64;
    out.write_str(&format!(
        "{} {label:>14}: {:.1}% avg F1 ({count} evals)\n",
        status_icon(avg),
        avg * 100.0
    ));
}

pub(crate) fn status_icon(ratio: f64) -> &'static str {
    if ratio > 0.75 {
        "✅"
    } else if ratio > 0.50 {
        "⚠️"
    } else {
        "❌"
    }
}

/// Go `computeRepeatMetrics`: pass@k and pass^k grouped by source eval file.
pub(crate) fn compute_repeat_metrics(results: &[CaseResult], k: usize) -> Option<RepeatMetrics> {
    if k <= 1 {
        return None;
    }
    let mut by_eval: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for r in results {
        let s = by_eval.entry(r.input_path.as_str()).or_default();
        s.1 += 1;
        if r.check_results().1.is_empty() {
            s.0 += 1;
        }
    }
    if by_eval.is_empty() {
        return None;
    }
    let any_pass = by_eval.values().filter(|(p, _)| *p > 0).count();
    let all_pass = by_eval.values().filter(|(p, t)| p == t).count();
    let total = by_eval.len();
    Some(RepeatMetrics {
        k,
        pass_k: any_pass as f64 / total as f64,
        hat_k: all_pass as f64 / total as f64,
        total,
        evals: compute_repeat_diagnostics(results, k),
    })
}
