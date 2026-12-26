//! Port of `pkg/evaluation/progress.go`.
//!
//! Deviation: Go sizes the bar with `term.GetSize(fd)`; without a terminal
//! crate the width comes from `$COLUMNS` on a TTY (80 otherwise).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use ruagent_support::concurrent::Map;
use tokio_util::sync::CancellationToken;

use super::types::CaseResult;
use super::writer::SharedWriter;

/// Live-updating progress display for evaluation runs.
pub(crate) struct ProgressBar {
    tty_out: SharedWriter,
    result_out: SharedWriter,
    #[allow(dead_code)]
    fd: i32,
    total: usize,
    pub(crate) completed: AtomicUsize,
    pub(crate) passed: AtomicUsize,
    pub(crate) failed: AtomicUsize,
    relevance_failed: AtomicUsize,
    size_failed: AtomicUsize,
    tool_calls_failed: AtomicUsize,
    assertion_failed: AtomicUsize,
    running: Map<String, ()>,
    is_tty: bool,
    /// Serializes output.
    mu: Mutex<()>,
}

impl ProgressBar {
    pub(crate) fn new(
        tty_out: SharedWriter,
        result_out: SharedWriter,
        fd: i32,
        total: usize,
        is_tty: bool,
    ) -> Self {
        Self {
            tty_out,
            result_out,
            fd,
            total,
            completed: AtomicUsize::new(0),
            passed: AtomicUsize::new(0),
            failed: AtomicUsize::new(0),
            relevance_failed: AtomicUsize::new(0),
            size_failed: AtomicUsize::new(0),
            tool_calls_failed: AtomicUsize::new(0),
            assertion_failed: AtomicUsize::new(0),
            running: Map::new(),
            is_tty,
            mu: Mutex::new(()),
        }
    }

    /// Renders every 100ms until `stop` fires, then renders the final line.
    pub(crate) async fn run(&self, stop: CancellationToken) {
        let period = Duration::from_millis(100);
        let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = stop.cancelled() => break,
                _ = ticker.tick() => self.render(false),
            }
        }
        self.render(true);
    }

    pub(crate) fn set_running(&self, title: &str) {
        self.running.store(title.to_string(), ());
    }

    pub(crate) fn complete(&self, title: &str, success: bool) {
        self.running.delete(&title.to_string());
        self.completed.fetch_add(1, Ordering::SeqCst);
        if success {
            self.passed.fetch_add(1, Ordering::SeqCst);
        } else {
            self.failed.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub(crate) fn print_result(&self, result: &CaseResult) {
        let _guard = self.mu.lock().unwrap();
        if self.is_tty {
            self.tty_out.write_str("\r\x1b[K");
        }
        let (successes, failures) = result.check_results();
        let success = failures.is_empty();
        for f in &failures {
            let counter = if f.starts_with("relevance") {
                &self.relevance_failed
            } else if f.starts_with("size") {
                &self.size_failed
            } else if f.starts_with("tool calls") {
                &self.tool_calls_failed
            } else if f.starts_with("assertion") {
                &self.assertion_failed
            } else {
                continue;
            };
            counter.fetch_add(1, Ordering::SeqCst);
        }
        let icon = if success {
            self.green("✓")
        } else {
            self.red("✗")
        };
        self.result_out.write_str(&format!(
            "{icon} {} (${:.6})\n",
            result.title, result.cost
        ));
        for s in &successes {
            self.result_out
                .write_str(&format!("  {} {s}\n", self.green("✓")));
        }
        for f in &failures {
            self.result_out.write_str(&format!("  {} {f}\n", self.red("✗")));
        }
    }

    pub(crate) fn green(&self, s: &str) -> String {
        if self.is_tty {
            format!("\x1b[32m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }

    pub(crate) fn red(&self, s: &str) -> String {
        if self.is_tty {
            format!("\x1b[31m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }

    fn terminal_width(&self) -> usize {
        if !self.is_tty {
            return 80;
        }
        std::env::var("COLUMNS")
            .ok()
            .and_then(|c| c.parse().ok())
            .filter(|w| *w > 0)
            .unwrap_or(80)
    }

    pub(crate) fn render(&self, final_render: bool) {
        let _guard = self.mu.lock().unwrap();
        let load = |a: &AtomicUsize| a.load(Ordering::SeqCst);
        let completed = load(&self.completed);
        let passed = load(&self.passed);
        let failed = load(&self.failed);

        let term_width = self.terminal_width();
        let bar_width = term_width.saturating_sub(80).clamp(10, 30);
        // checked_div: total == 0 yields None, matching the old zero branch.
        let (filled, percent) = (
            (completed * bar_width)
                .checked_div(self.total)
                .map_or(0, |v| v.min(bar_width)),
            (completed * 100).checked_div(self.total).unwrap_or(0),
        );
        let bar = "█".repeat(filled) + &"░".repeat(bar_width - filled);

        let mut running_count = 0;
        let mut first_name = String::new();
        self.running.range(|k, _| {
            running_count += 1;
            if first_name.is_empty() {
                first_name = k.clone();
            }
            true
        });

        let mut counts = format!(
            "{} {}",
            self.green(&format!("✓{passed}")),
            self.red(&format!("✗{failed}"))
        );
        if failed > 0 {
            let mut breakdown = Vec::new();
            for (label, counter) in [
                ("relv", &self.relevance_failed),
                ("size", &self.size_failed),
                ("tools", &self.tool_calls_failed),
                ("assert", &self.assertion_failed),
            ] {
                let n = load(counter);
                if n > 0 {
                    breakdown.push(format!("{label} {}", self.red(&format!("✗{n}"))));
                }
            }
            if !breakdown.is_empty() {
                counts.push_str(&format!(" ({})", breakdown.join(", ")));
            }
        }

        let mut status = format!(
            "[{bar}] {percent:>3}% ({completed}/{}) {counts}",
            self.total
        );
        if running_count > 0 {
            // Go measures len(status) in bytes.
            let available = term_width.saturating_sub(status.len() + 10).max(5);
            let runes: Vec<char> = first_name.chars().collect();
            let name = if runes.len() > available {
                runes[..available - 1].iter().collect::<String>() + "…"
            } else {
                first_name
            };
            if running_count == 1 {
                status.push_str(&format!(" | {name}"));
            } else {
                status.push_str(&format!(" | {name} +{} more", running_count - 1));
            }
        }

        if self.is_tty {
            self.tty_out.write_str(&format!("\r\x1b[K{status}"));
            if final_render {
                self.tty_out.write_str("\n");
            }
        } else if final_render {
            self.result_out.write_str(&format!("{status}\n"));
        }
    }
}
