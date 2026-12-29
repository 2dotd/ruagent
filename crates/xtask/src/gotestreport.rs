//! Port of docker-agent `scripts/gotestreport`: tees a `go test -json`
//! event stream to a raw file, prints only failing (or package-level) test
//! output grouped per root test, and writes a timing summary (GitHub step
//! summary when `GITHUB_STEP_SUMMARY` is set).
//!
//! Kept Go-format because the docker-agent CI streams and the e2e suite
//! (`crates/itest`) can drive `go test` fixtures; for cargo, the same report
//! applies to `cargo nextest --message-format libtest-json` output, which
//! uses the same `Action/Package/Test/Elapsed/Output` shape.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{BufRead, Write};
use std::path::Path;

use anyhow::{anyhow, Context as _, Result};
use serde::Deserialize;

pub const REPORT_LIMIT: usize = 10;
pub const ERR_TESTS_FAILED: &str = "tests failed";

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct TestEvent {
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub package: String,
    #[serde(default)]
    pub test: String,
    #[serde(default)]
    pub elapsed: f64,
    #[serde(default)]
    pub output: String,
}

#[derive(Debug, Clone)]
struct Timing {
    name: String,
    elapsed: f64,
}

struct OutputGroup {
    root: String,
    events: Vec<(String, String)>,
}

#[derive(Default)]
struct PackageOutput {
    groups: Vec<OutputGroup>,
    group_indexes: HashMap<String, usize>,
    completed: HashSet<String>,
}

impl PackageOutput {
    fn add_output(&mut self, test: &str, output: &str) {
        let root = test.split('/').next().unwrap_or_default().to_string();
        let idx = *self.group_indexes.entry(root.clone()).or_insert_with(|| {
            self.groups.push(OutputGroup {
                root,
                events: Vec::new(),
            });
            self.groups.len() - 1
        });
        self.groups[idx]
            .events
            .push((test.to_string(), output.to_string()));
    }
}

#[derive(Default)]
pub struct Report {
    tests: Vec<Timing>,
    packages: Vec<Timing>,
    pub failed: bool,
    pub parse_errors: Vec<String>,
}

impl Report {
    pub fn add(&mut self, e: &TestEvent) {
        if e.action == "fail" {
            self.failed = true;
        }
        if e.elapsed <= 0.0 || !matches!(e.action.as_str(), "pass" | "fail" | "skip") {
            return;
        }
        if !e.test.is_empty() {
            self.tests.push(Timing {
                name: format!("{}: {}", e.package, e.test),
                elapsed: e.elapsed,
            });
        } else if !e.package.is_empty() {
            self.packages.push(Timing {
                name: e.package.clone(),
                elapsed: e.elapsed,
            });
        }
    }
}

fn is_package_terminal(e: &TestEvent) -> bool {
    e.test.is_empty() && matches!(e.action.as_str(), "pass" | "fail" | "skip")
}

fn live_err(e: std::io::Error) -> anyhow::Error {
    anyhow!("write live test output: {e}")
}

fn flush(out: &mut dyn Write, p: Option<&PackageOutput>, failed: bool) -> Result<()> {
    let Some(p) = p else { return Ok(()) };
    for g in &p.groups {
        for (test, output) in &g.events {
            if !g.root.is_empty() && (!failed || p.completed.contains(test)) {
                continue;
            }
            out.write_all(output.as_bytes()).map_err(live_err)?;
        }
    }
    Ok(())
}

/// Go `process`: the report is returned even when an error occurred.
pub fn process(
    input: &mut dyn BufRead,
    raw: &mut dyn Write,
    live: &mut dyn Write,
) -> (Report, Option<anyhow::Error>) {
    let mut r = Report::default();
    let err = process_into(input, raw, live, &mut r).err();
    (r, err)
}

fn process_into(
    input: &mut dyn BufRead,
    raw: &mut dyn Write,
    live: &mut dyn Write,
    r: &mut Report,
) -> Result<()> {
    let mut outputs: BTreeMap<String, PackageOutput> = BTreeMap::new();
    let mut n = 0;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let read = input
            .read_until(b'\n', &mut buf)
            .map_err(|e| anyhow!("read event stream: {e}"))?;
        if read == 0 {
            break;
        }
        n += 1;
        raw.write_all(&buf)
            .map_err(|e| anyhow!("write raw event stream: {e}"))?;
        let line = String::from_utf8_lossy(&buf);
        let event: TestEvent = match serde_json::from_str(line.strip_suffix('\n').unwrap_or(&line))
        {
            Ok(e) => e,
            Err(err) => {
                r.parse_errors
                    .push(format!("decode event on line {n}: {err}"));
                live.write_all(&buf).map_err(live_err)?;
                continue;
            }
        };
        r.add(&event);
        if event.package.is_empty() {
            live.write_all(event.output.as_bytes()).map_err(live_err)?;
        } else {
            let p = outputs.entry(event.package.clone()).or_default();
            if !event.output.is_empty() {
                p.add_output(&event.test, &event.output);
            }
            if matches!(event.action.as_str(), "pass" | "skip") && !event.test.is_empty() {
                p.completed.insert(event.test.clone());
            }
        }
        if is_package_terminal(&event) {
            let p = outputs.remove(&event.package);
            flush(live, p.as_ref(), event.action == "fail")?;
        }
    }
    // Packages without a terminal event were truncated (crash, timeout).
    if !outputs.is_empty() {
        r.failed = true;
        for p in outputs.values() {
            flush(live, Some(p), true)?;
        }
    }
    if !r.parse_errors.is_empty() {
        return Err(anyhow!(r.parse_errors.join("\n")));
    }
    Ok(())
}

fn write_timings(out: &mut String, heading: &str, timings: &[Timing]) {
    let mut t = timings.to_vec();
    t.sort_by(|a, b| {
        b.elapsed
            .partial_cmp(&a.elapsed)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    t.truncate(REPORT_LIMIT);
    let _ = write!(out, "### {heading}\n\n");
    if t.is_empty() {
        out.push_str("No timing data.\n\n");
        return;
    }
    out.push_str("| Name | Duration |\n| --- | ---: |\n");
    for item in t {
        let _ = writeln!(
            out,
            "| `{}` | {:.2}s |",
            item.name.replace('|', "\\|"),
            item.elapsed
        );
    }
    out.push('\n');
}

/// Go `writeSummary`: appends to `summary_path` when set, else `fallback`.
pub fn write_summary(
    r: &Report,
    summary_path: Option<&Path>,
    fallback: &mut dyn Write,
) -> Result<()> {
    let mut status = if r.failed {
        "failed".to_string()
    } else {
        "passed".to_string()
    };
    if !r.parse_errors.is_empty() {
        let _ = write!(status, "; {} malformed event(s)", r.parse_errors.len());
    }
    let mut text = format!("## Go test timing\n\nStatus: **{status}**\n\n");
    write_timings(&mut text, "Slowest tests", &r.tests);
    write_timings(&mut text, "Slowest packages", &r.packages);
    match summary_path {
        Some(p) => std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .context("open GitHub step summary")?
            .write_all(text.as_bytes()),
        None => fallback.write_all(text.as_bytes()),
    }
    .context("write test summary")
}

/// Go `run`: every failure is reported (Go `errors.Join`).
pub fn run(
    input: &mut dyn BufRead,
    live: &mut dyn Write,
    fallback: &mut dyn Write,
    out_path: &Path,
    summary_path: Option<&Path>,
) -> Result<()> {
    if let Some(dir) = out_path.parent() {
        std::fs::create_dir_all(dir).context("create output directory")?;
    }
    let mut out = std::fs::File::create(out_path).context("create raw event file")?;
    let mut failures = Vec::new();
    let (report, err) = process(input, &mut out, live);
    if let Some(e) = err {
        failures.push(e.to_string());
    }
    if let Err(e) = out.flush() {
        failures.push(format!("close raw event file: {e}"));
    }
    drop(out);
    if let Err(e) = write_summary(&report, summary_path, fallback) {
        failures.push(format!("{e:#}"));
    }
    if report.failed {
        failures.push(ERR_TESTS_FAILED.into());
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(anyhow!(failures.join("\n")))
    }
}

#[cfg(test)]
#[path = "gotestreport_tests.rs"]
mod tests;
