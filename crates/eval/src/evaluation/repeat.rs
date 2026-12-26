//! Port of `pkg/evaluation/repeat.go`.

use std::collections::{BTreeMap, HashMap};

use super::tabwriter::TabWriter;
use super::types::{CaseResult, RepeatCostMetrics, RepeatCostOutlier, RepeatEvalMetrics};
use super::writer::Writer;

pub(crate) fn compute_repeat_diagnostics(results: &[CaseResult], k: usize) -> Vec<RepeatEvalMetrics> {
    let mut by_eval: HashMap<&str, Vec<&CaseResult>> = HashMap::new();
    for r in results {
        // Cancelled runs leave zero-value slots for evaluations never started.
        if r.input_path.is_empty() {
            continue;
        }
        by_eval.entry(r.input_path.as_str()).or_default().push(r);
    }

    let mut evals: Vec<RepeatEvalMetrics> = by_eval
        .into_iter()
        .map(|(path, runs)| {
            let mut m = RepeatEvalMetrics {
                input_path: path.to_string(),
                total: runs.len(),
                ..Default::default()
            };
            let mut costs = Vec::new();
            for r in runs {
                if r.check_results().1.is_empty() {
                    m.passed += 1;
                } else {
                    let title = if r.title.is_empty() { path } else { &r.title };
                    m.failed_runs.push(title.to_string());
                }
                if !r.error.is_empty() {
                    m.errors += 1;
                    continue;
                }
                costs.push(r);
            }
            m.failed_runs.sort();
            m.cost = compute_repeat_cost(costs);
            m.status = if m.total < k {
                "incomplete"
            } else if m.passed == m.total {
                "stable"
            } else if m.passed == 0 {
                "failing"
            } else {
                "flaky"
            }
            .to_string();
            m
        })
        .collect();

    evals.sort_by(|a, b| {
        repeat_status_rank(&a.status)
            .cmp(&repeat_status_rank(&b.status))
            .then_with(|| a.input_path.cmp(&b.input_path))
    });
    evals
}

fn repeat_status_rank(status: &str) -> u8 {
    match status {
        "flaky" => 0,
        "failing" => 1,
        "incomplete" => 2,
        _ => 3,
    }
}

pub(crate) fn compute_repeat_cost(mut runs: Vec<&CaseResult>) -> Option<RepeatCostMetrics> {
    if runs.is_empty() {
        return None;
    }
    runs.sort_by(|a, b| a.cost.total_cmp(&b.cost).then_with(|| a.title.cmp(&b.title)));
    let mid = runs.len() / 2;
    let mut median = runs[mid].cost;
    if runs.len().is_multiple_of(2) {
        median = runs[mid - 1].cost / 2.0 + median / 2.0;
    }
    let mut m = RepeatCostMetrics {
        samples: runs.len(),
        median,
        min: runs[0].cost,
        max: runs[runs.len() - 1].cost,
        outliers: Vec::new(),
    };
    // Avoid labelling one of two observations, or unpriced runs, as outliers.
    if runs.len() >= 3 && median > 0.0 {
        m.outliers = runs
            .iter()
            .filter(|r| r.cost > 2.0 * median)
            .map(|r| RepeatCostOutlier {
                title: r.title.clone(),
                cost: r.cost,
            })
            .collect();
    }
    Some(m)
}

pub(crate) fn print_repeat_diagnostics(out: &dyn Writer, evals: &[RepeatEvalMetrics]) {
    if evals.is_empty() {
        return;
    }
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for e in evals {
        *counts.entry(e.status.as_str()).or_default() += 1;
    }
    let count = |s: &str| counts.get(s).copied().unwrap_or(0);
    out.write_str(&format!(
        "\n  Stability: {} stable, {} flaky, {} failing, {} incomplete\n",
        count("stable"),
        count("flaky"),
        count("failing"),
        count("incomplete")
    ));
    let mut tw = TabWriter::new(2, 2);
    tw.write("  EVAL\tSTATUS\tPASSED\tERRORS\tCOST MEDIAN [MIN, MAX]\t\n");
    for e in evals {
        let cost = match &e.cost {
            Some(c) => format!(
                "${:.6} [${:.6}, ${:.6}] (n={})",
                c.median, c.min, c.max, c.samples
            ),
            None => "n/a".to_string(),
        };
        tw.write(&format!(
            "  {}\t{}\t{}/{}\t{}\t{}\t\n",
            e.input_path, e.status, e.passed, e.total, e.errors, cost
        ));
    }
    out.write_str(&tw.flush());

    for e in evals.iter().filter(|e| !e.failed_runs.is_empty()) {
        out.write_str(&format!(
            "  Failed repetitions ({}): {}\n",
            e.input_path,
            e.failed_runs.join(", ")
        ));
    }

    let mut has_outliers = false;
    for e in evals {
        let Some(c) = &e.cost else { continue };
        for o in &c.outliers {
            if !has_outliers {
                out.write_str(
                    "\n  Cost outliers (>2x per-eval median; at least 3 non-error runs):\n",
                );
                has_outliers = true;
            }
            out.write_str(&format!(
                "   {} ({}): ${:.6} ({:.1}x median)\n",
                o.title,
                e.input_path,
                o.cost,
                o.cost / c.median
            ));
        }
    }
}
