//! Port of `pkg/leantui/ui/usage.go`: per-session token and cost usage for
//! the status footer.
//!
//! Deviation: Go's `TotalCost` sums a map in random iteration order (the
//! result can differ in the last float ulp); the Rust port sums a
//! `HashMap` the same way. No Go test file exists for this module; the
//! tests below cover the edge paths (root adoption, stack precedence,
//! fallback order, reset/recover).

use std::collections::HashMap;

/// `UsageSnapshot`: the per-session token and cost usage summarized in the
/// status footer.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct UsageSnapshot {
    pub context_length: i64,
    pub context_limit: i64,
    pub tokens: i64,
    pub cost: f64,
    pub compaction_threshold: f64,
}

/// `UsageTracker`: aggregates per-session token usage so the footer can show
/// the active session's context window alongside the total cost of the whole
/// run (the root session plus any nested agent sessions). It keeps a stack
/// of in-flight sessions so the "active" session is whichever stream is on
/// top.
#[derive(Debug, Default)]
pub struct UsageTracker {
    by_session: HashMap<String, UsageSnapshot>,
    root_session_id: String,
    latest_session_id: String,
    stack: Vec<String>,
}

impl UsageTracker {
    /// `NewUsageTracker`.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.by_session = HashMap::new();
        self.root_session_id = String::new();
        self.latest_session_id = String::new();
        self.stack = Vec::new();
    }

    /// `RecoverIdle`: restores root context selection without discarding
    /// accounted usage.
    pub fn recover_idle(&mut self, session_id: &str) {
        self.stack = Vec::new();
        if !session_id.is_empty() {
            self.root_session_id = session_id.to_string();
        }
    }

    /// `StreamStarted`: pushes a newly-started session onto the active
    /// stack, adopting the first one as the root session.
    pub fn stream_started(&mut self, session_id: &str) {
        if session_id.is_empty() {
            return;
        }
        if self.stack.is_empty() {
            self.root_session_id = session_id.to_string();
        }
        self.stack.push(session_id.to_string());
    }

    /// `StreamStopped`: pops the most recently-started session off the
    /// active stack.
    pub fn stream_stopped(&mut self) {
        self.stack.pop();
    }

    /// `Record`: stores usage for a session, adopting the first session
    /// seen as the root when no stream has started yet.
    pub fn record(&mut self, session_id: &str, snapshot: UsageSnapshot) {
        if self.root_session_id.is_empty() && self.by_session.is_empty() {
            self.root_session_id = session_id.to_string();
        }
        self.by_session
            .insert(session_id.to_string(), snapshot);
        self.latest_session_id = session_id.to_string();
    }

    pub fn is_empty(&self) -> bool {
        self.by_session.is_empty()
    }

    pub fn total_cost(&self) -> f64 {
        self.by_session.values().map(|usage| usage.cost).sum()
    }

    /// `Active`: returns the usage of the session whose context the footer
    /// should show: the top of the active stack, else the root, else the
    /// most recent, else the sole recorded session.
    pub fn active(&self) -> (UsageSnapshot, bool) {
        if let Some(top) = self.stack.last() {
            let usage = self.by_session.get(top).copied().unwrap_or_default();
            return (usage, self.by_session.contains_key(top));
        }
        if !self.root_session_id.is_empty() {
            let usage = self
                .by_session
                .get(&self.root_session_id)
                .copied()
                .unwrap_or_default();
            return (usage, self.by_session.contains_key(&self.root_session_id));
        }
        if !self.latest_session_id.is_empty() {
            let usage = self
                .by_session
                .get(&self.latest_session_id)
                .copied()
                .unwrap_or_default();
            return (usage, self.by_session.contains_key(&self.latest_session_id));
        }
        if self.by_session.len() == 1 {
            if let Some((_, usage)) = self.by_session.iter().next() {
                return (*usage, true);
            }
        }
        (UsageSnapshot::default(), false)
    }

    pub fn root_session_id(&self) -> &str {
        &self.root_session_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(cost: f64, tokens: i64) -> UsageSnapshot {
        UsageSnapshot {
            context_length: tokens,
            context_limit: 200_000,
            tokens,
            cost,
            compaction_threshold: 0.9,
        }
    }

    // Edge path: Record adopts the first session as root; TotalCost sums
    // every recorded session.
    #[test]
    fn usage_tracker_record_adopts_root_and_sums_cost() {
        let mut u = UsageTracker::new();
        assert!(u.is_empty());
        assert_eq!(u.active(), (UsageSnapshot::default(), false));

        u.record("a", snap(0.25, 100));
        u.record("b", snap(0.75, 50));
        assert_eq!("a", u.root_session_id());
        assert!(!u.is_empty());
        assert_eq!(1.0, u.total_cost());

        let (active, ok) = u.active();
        assert!(ok);
        assert_eq!(100, active.context_length); // root "a" wins over latest "b"
    }

    // Edge path: the stack top is the active session; popping falls back
    // to the root.
    #[test]
    fn usage_tracker_stack_precedence() {
        let mut u = UsageTracker::new();
        u.stream_started("x");
        u.stream_started("y");
        u.record("x", snap(0.1, 10));
        u.record("y", snap(0.2, 20));

        let (active, ok) = u.active();
        assert!(ok);
        assert_eq!(20, active.context_length); // top of stack

        u.stream_stopped();
        let (active, ok) = u.active();
        assert!(ok);
        assert_eq!(10, active.context_length); // "x" is now top… and root

        u.stream_stopped();
        let (active, ok) = u.active();
        assert!(ok);
        assert_eq!(10, active.context_length); // stack empty → root "x"
    }

    // Edge path: root-missing, latest and sole-session fallbacks.
    #[test]
    fn usage_tracker_active_fallbacks() {
        // Root set but unknown: Active returns (zero, false) — Go returns
        // straight from the root branch without falling through.
        let mut u = UsageTracker::new();
        u.recover_idle("q");
        u.record("b", snap(0.1, 5));
        assert_eq!(u.active(), (UsageSnapshot::default(), false));

        // Root empty, latest known, more than one session: latest wins.
        let mut u = UsageTracker::new();
        u.record("", snap(0.1, 5));
        u.record("b", snap(0.2, 6));
        let (active, ok) = u.active();
        assert!(ok);
        assert_eq!(6, active.context_length);

        // Sole recorded session (recorded under the empty id): returned
        // from the map directly.
        let mut u = UsageTracker::new();
        u.record("", snap(0.3, 7));
        let (active, ok) = u.active();
        assert!(ok);
        assert_eq!(7, active.context_length);
    }

    // Edge path: RecoverIdle keeps accounted usage; Reset clears all.
    #[test]
    fn usage_tracker_reset_and_recover_idle() {
        let mut u = UsageTracker::new();
        u.record("a", snap(0.25, 100));
        u.stream_started("nested");

        u.recover_idle("a");
        assert!(!u.is_empty());
        assert_eq!(0.25, u.total_cost());
        let (active, ok) = u.active();
        assert!(ok);
        assert_eq!(100, active.context_length); // stack cleared → root "a"

        u.reset();
        assert!(u.is_empty());
        assert_eq!("", u.root_session_id());
        assert_eq!(0.0, u.total_cost());
        assert_eq!(u.active(), (UsageSnapshot::default(), false));
    }
}