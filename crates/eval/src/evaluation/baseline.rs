//! Port of `pkg/evaluation/baseline.go`: regression gate against a saved run.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::error::{Error, Result};
use super::scoring::compute_summary;
use super::tabwriter::TabWriter;
use super::types::{CaseResult, EvalRun, RunOutput, Summary};
use super::writer::Writer;

/// Go `Metrics`: comparable rates of a run. A rate is 0 when its denominator
/// is 0; the `has_*` flag says whether it means anything.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Metrics {
    pub total_evals: usize,
    pub failed_evals: usize,
    pub failure_rate: f64,

    pub size_pass_rate: f64,
    pub has_sizes: bool,

    pub tools_f1_mean: f64,
    pub has_tools: bool,

    pub relevance_rate: f64,
    pub has_relevance: bool,

    pub assertion_rate: f64,
    pub has_assertions: bool,

    #[serde(rename = "pass_at_k", skip_serializing_if = "is_zero_f")]
    pub pass_k: f64,
    #[serde(rename = "pass_hat_k", skip_serializing_if = "is_zero_f")]
    pub hat_k: f64,
    #[serde(skip_serializing_if = "is_zero_u")]
    pub repeat_k: usize,
    pub has_repeat: bool,

    pub total_cost: f64,
}

fn is_zero_f(v: &f64) -> bool {
    *v == 0.0
}
fn is_zero_u(v: &usize) -> bool {
    *v == 0
}
fn is_false(v: &bool) -> bool {
    !*v
}

pub(crate) fn metrics_of_summary(s: &Summary) -> Metrics {
    let mut m = Metrics {
        total_evals: s.total_evals,
        failed_evals: s.failed_evals,
        total_cost: s.total_cost,
        ..Default::default()
    };
    if s.total_evals > 0 {
        m.failure_rate = s.failed_evals as f64 / s.total_evals as f64;
    }
    if s.sizes_total > 0 {
        m.has_sizes = true;
        m.size_pass_rate = s.sizes_passed as f64 / s.sizes_total as f64;
    }
    if s.tools_count > 0 {
        m.has_tools = true;
        m.tools_f1_mean = s.tools_f1_sum / s.tools_count as f64;
    }
    if s.relevance_total > 0.0 {
        m.has_relevance = true;
        m.relevance_rate = s.relevance_passed / s.relevance_total;
    }
    if s.assertions_total > 0 {
        m.has_assertions = true;
        m.assertion_rate = s.assertions_passed as f64 / s.assertions_total as f64;
    }
    if let Some(r) = &s.repeat_metrics {
        m.has_repeat = true;
        m.repeat_k = r.k;
        m.pass_k = r.pass_k;
        m.hat_k = r.hat_k;
    }
    m
}

/// Go `MetricsOf`.
pub fn metrics_of(run: Option<&EvalRun>) -> Metrics {
    run.map(|r| metrics_of_summary(&compute_summary(&r.results)))
        .unwrap_or_default()
}

/// Go `Baseline`: a saved run reduced to what the gate needs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Baseline {
    pub name: String,
    pub summary: Summary,
    /// Evaluation key (see `session_eval_key`) → passed.
    pub passed: BTreeMap<String, bool>,
}

/// Go `MetricDelta`. `regressed`, not the sign of `delta`, is what gates.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MetricDelta {
    pub name: String,
    pub baseline: f64,
    pub current: f64,
    pub delta: f64,
    pub regressed: bool,
    /// Reported but never gates.
    #[serde(skip_serializing_if = "is_false")]
    pub informational: bool,
}

/// Go `EvalChange`: one evaluation's pass/fail transition.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EvalChange {
    pub eval: String,
    /// "pass", "fail", or "absent".
    pub was: String,
    pub now: String,
    pub regressed: bool,
}

/// Go `Comparison`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Comparison {
    pub baseline: Metrics,
    pub current: Metrics,
    pub tolerance: f64,
    pub deltas: Vec<MetricDelta>,
    pub changes: Vec<EvalChange>,
    pub regressed: bool,
}

/// Go `MaxTolerance`: a rate cannot move by more than 1.0.
pub const MAX_TOLERANCE: f64 = 1.0;

/// Go `LoadBaseline`: reads the run JSON the eval command writes, rejecting
/// a file without evaluations (a gate must fail closed).
pub fn load_baseline(path: impl AsRef<Path>) -> Result<Baseline> {
    let path = path.as_ref();
    let shown = path.display().to_string();
    let data = std::fs::read(path)
        .map_err(|e| Error::from(e).wrap(format!("reading baseline {shown:?}")))?;
    let output: RunOutput = serde_json::from_slice(&data)
        .map_err(|e| Error::from(e).wrap(format!("parsing baseline {shown:?}")))?;
    let mut baseline = Baseline {
        name: output.name,
        summary: output.summary,
        passed: BTreeMap::new(),
    };
    for sess in &output.sessions {
        if let Some(r) = &sess.eval_result {
            baseline
                .passed
                .insert(session_eval_key(&sess.input_id, &sess.title), r.passed);
        }
    }
    if baseline.summary.total_evals == 0 && baseline.passed.is_empty() {
        return Err(Error::Detail {
            source: Box::new(Error::NoBaselineEvals),
            detail: format!("{shown:?} is not an evaluation run written by `docker agent eval`"),
        });
    }
    Ok(baseline)
}

/// Go `Compare`. `tolerance` bounds aggregate-rate movement only; a
/// pass → fail transition gates regardless. Cost never gates.
pub fn compare(
    baseline: Option<&Baseline>,
    current: Option<&EvalRun>,
    tolerance: f64,
) -> Result<Comparison> {
    let baseline = baseline.ok_or(Error::NoBaselineEvals)?;
    let current = current
        .filter(|c| !c.results.is_empty())
        .ok_or(Error::NoCurrentEvals)?;
    let tolerance = tolerance.max(0.0);

    let mut c = Comparison {
        baseline: metrics_of_summary(&baseline.summary),
        current: metrics_of(Some(current)),
        tolerance,
        ..Default::default()
    };

    let mut gating = 0;
    let (b, cur) = (&c.baseline, &c.current);
    let quality = [
        ("size pass rate", b.size_pass_rate, cur.size_pass_rate, b.has_sizes, cur.has_sizes),
        ("tool F1 mean", b.tools_f1_mean, cur.tools_f1_mean, b.has_tools, cur.has_tools),
        (
            "relevance rate",
            b.relevance_rate,
            cur.relevance_rate,
            b.has_relevance,
            cur.has_relevance,
        ),
        (
            "assertion rate",
            b.assertion_rate,
            cur.assertion_rate,
            b.has_assertions,
            cur.has_assertions,
        ),
    ];
    let mut deltas = Vec::new();
    for (name, base, now, has_base, has_cur) in quality {
        if !has_base || !has_cur {
            continue;
        }
        deltas.push(MetricDelta {
            name: name.into(),
            baseline: base,
            current: now,
            delta: now - base,
            regressed: now < base - tolerance,
            informational: false,
        });
        gating += 1;
    }
    if b.total_evals > 0 && cur.total_evals > 0 {
        deltas.push(MetricDelta {
            name: "failure rate".into(),
            baseline: b.failure_rate,
            current: cur.failure_rate,
            delta: cur.failure_rate - b.failure_rate,
            regressed: cur.failure_rate > b.failure_rate + tolerance,
            informational: false,
        });
        gating += 1;
    }

    c.changes = compare_evals(baseline, current);
    if gating == 0 && !any_shared(baseline, current) {
        return Err(Error::NothingComparable);
    }

    deltas.push(MetricDelta {
        name: "total cost".into(),
        baseline: b.total_cost,
        current: cur.total_cost,
        delta: cur.total_cost - b.total_cost,
        regressed: false,
        informational: true,
    });
    // pass@k / pass^k derive from the per-eval results the changes gate on.
    if b.has_repeat && cur.has_repeat {
        deltas.push(MetricDelta {
            name: format!("pass@{}", cur.repeat_k),
            baseline: b.pass_k,
            current: cur.pass_k,
            delta: cur.pass_k - b.pass_k,
            regressed: false,
            informational: true,
        });
        deltas.push(MetricDelta {
            name: format!("pass^{}", cur.repeat_k),
            baseline: b.hat_k,
            current: cur.hat_k,
            delta: cur.hat_k - b.hat_k,
            regressed: false,
            informational: true,
        });
    }
    c.deltas = deltas;
    c.regressed = c.deltas.iter().any(|d| d.regressed && !d.informational)
        || c.changes.iter().any(|ch| ch.regressed);
    Ok(c)
}

fn any_shared(baseline: &Baseline, current: &EvalRun) -> bool {
    current
        .results
        .iter()
        .any(|r| baseline.passed.contains_key(&result_eval_key(r)))
}

/// Go `compareEvals`: only pass → fail regresses; added/removed evals are
/// reported but do not gate.
fn compare_evals(baseline: &Baseline, current: &EvalRun) -> Vec<EvalChange> {
    let mut now: BTreeMap<String, bool> = BTreeMap::new();
    for r in &current.results {
        // Repetitions collapse pessimistically: a flaky pass is not a pass.
        let passed = result_passed(r);
        now.entry(result_eval_key(r))
            .and_modify(|p| *p = *p && passed)
            .or_insert(passed);
    }
    let keys: BTreeSet<&String> = baseline.passed.keys().chain(now.keys()).collect();
    let mut changes: Vec<EvalChange> = keys
        .into_iter()
        .filter_map(|k| {
            let base = baseline.passed.get(k).copied();
            let cur = now.get(k).copied();
            let ch = EvalChange {
                eval: k.clone(),
                was: pass_label(base),
                now: pass_label(cur),
                regressed: base == Some(true) && cur == Some(false),
            };
            (ch.was != ch.now).then_some(ch)
        })
        .collect();
    // Regressions first, then alphabetical.
    changes.sort_by(|a, b| b.regressed.cmp(&a.regressed).then_with(|| a.eval.cmp(&b.eval)));
    changes
}

/// Go `resultEvalKey`: InputID first, then the display title (which carries
/// the `#N` repeat suffix), then the input path.
fn result_eval_key(r: &CaseResult) -> String {
    let input_id = r.session.as_ref().map_or("", |s| s.input_id.as_str());
    let title = if r.title.is_empty() {
        &r.input_path
    } else {
        &r.title
    };
    session_eval_key(input_id, title)
}

fn session_eval_key(input_id: &str, title: &str) -> String {
    if input_id.is_empty() {
        title.to_string()
    } else {
        input_id.to_string()
    }
}

fn pass_label(v: Option<bool>) -> String {
    match v {
        None => "absent",
        Some(true) => "pass",
        Some(false) => "fail",
    }
    .to_string()
}

/// Go `resultPassed`: delegates to `check_results`, the same decision the
/// eval command prints and saves.
pub(crate) fn result_passed(r: &CaseResult) -> bool {
    r.check_results().1.is_empty()
}

/// Go `PrintComparison`.
pub fn print_comparison(out: &dyn Writer, c: &Comparison) {
    out.write_str(&format!(
        "\nBaseline comparison (tolerance {:.3})\n",
        c.tolerance
    ));
    let mut tw = TabWriter::new(0, 2);
    tw.write("METRIC\tBASELINE\tCURRENT\tDELTA\t\n");
    for d in &c.deltas {
        let marker = if d.regressed {
            "! "
        } else if d.informational {
            "· "
        } else {
            "  "
        };
        tw.write(&format!(
            "{marker}{}\t{:.3}\t{:.3}\t{:+.3}\t\n",
            d.name, d.baseline, d.current, d.delta
        ));
    }
    out.write_str(&tw.flush());

    if !c.changes.is_empty() {
        out.write_str("\nChanged evaluations\n");
        let mut tw = TabWriter::new(0, 2);
        for ch in &c.changes {
            let marker = if ch.regressed { "! " } else { "  " };
            tw.write(&format!("{marker}{}\t{} → {}\t\n", ch.eval, ch.was, ch.now));
        }
        out.write_str(&tw.flush());
    }

    if c.regressed {
        out.write_str("\n❌ Regression against baseline\n");
    } else {
        out.write_str("\n✅ No regression against baseline\n");
    }
}
