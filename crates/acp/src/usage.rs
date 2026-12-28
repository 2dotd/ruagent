//! Port of docker-agent `pkg/acp/usage.go` (all 79 lines): the usage
//! accounting half of the acp `Session` — the per-session cost map, the
//! root context gauge, and the token-usage event funnel.
//!
//! The Go methods hang off `*Session` and assume callers hold `s.mu`;
//! here they become a plain `UsageTracker` state machine — the future acp
//! `Session` embeds it and serializes access. Where Go reads `s.sess`, the
//! Rust methods take the runtime `Session` as a parameter; `None` mirrors
//! Go's `s.sess == nil` guard in `recordUsage`.
//!
//! Deviations:
//! - Go's `event == nil` / `event.Usage == nil` guards are unrepresentable
//!   (`&Event`, value `Usage`): a default-`Usage` event (what Go builds
//!   from a nil `*Usage`) contributes cost `0.0` and — when its session id
//!   is the root — would zero the root gauge instead of leaving it intact.
//!   The runtime never emits nil usage, so this is unreachable in practice.
//! - Go's `usageCosts == nil` init check becomes `usage_costs.is_empty()`:
//!   the seed only ever enters through `record_cost`, which rejects
//!   invalid values, so a rejected seed leaves the map empty either way —
//!   the observable state is identical.
//! - `record_usage` on a non-`TokenUsage` event returns `None` (Go's typed
//!   `*runtime.TokenUsageEvent` parameter makes that uncallable).
//! - `LocalRuntime::session_usage` (Go `runtime.SessionUsage`) takes the
//!   compaction threshold explicitly; usage.go omits it, so `0.0` is
//!   passed. Go also clamps the session cost to `math.MaxFloat64` inside
//!   `SessionUsage`; the Rust runtime port does not, while the tracker's
//!   `total_usage_cost` clamps like Go.

use std::collections::HashMap;

use ruagent_runtime::runtime::event::{Event, Usage};
use ruagent_runtime::runtime::LocalRuntime;
use ruagent_runtime::session::Session;

/// Go: the usage fields of `Session` (`usageCosts`, `rootUsage`,
/// `usageAgent`, `contextLimit`) plus the root session id (`s.sess.ID`).
///
/// The Go methods lock `s.mu`; callers of this tracker must serialize
/// access themselves (the future acp `Session` wraps it in a mutex).
pub struct UsageTracker {
    /// Go `s.usageCosts`: latest valid cost per session id.
    usage_costs: HashMap<String, f64>,
    /// Go `s.rootUsage`: the root session's gauge; only root events own it.
    root_usage: Option<Usage>,
    /// Go `s.usageAgent`: the agent that produced `root_usage`.
    usage_agent: String,
    /// Go `s.contextLimit`.
    context_limit: i64,
    /// Go `s.sess.ID` (the root session id).
    session_id: String,
}

impl UsageTracker {
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            usage_costs: HashMap::new(),
            root_usage: None,
            usage_agent: String::new(),
            context_limit: 0,
            session_id: session_id.into(),
        }
    }

    /// Go `(*Session).recordUsage` (usage.go:10): replaces cumulative
    /// costs; only the root owns the context gauge. `sess` is `None` when
    /// the acp session has no runtime session yet (Go's `s.sess == nil`).
    pub fn record_usage(&mut self, event: &Event, sess: Option<&Session>) -> Option<Usage> {
        let Event::TokenUsage {
            ctx,
            session_id,
            usage,
            ..
        } = event
        else {
            return None;
        };
        if session_id.is_empty() {
            return None;
        }
        let sess = sess?;
        self.init_usage_costs(sess);
        self.record_cost(session_id, usage.cost);
        if session_id == &self.session_id {
            if usage.context_length < 0 || usage.context_limit < 0 {
                return None;
            }
            self.usage_agent = ctx.agent_name.clone();
            self.context_limit = usage.context_limit;
            self.root_usage = Some(usage.clone());
        }
        let mut root = self.root_usage.clone()?;
        root.cost = self.total_usage_cost();
        Some(root)
    }

    /// Go `(*Session).currentUsage` (usage.go:39): refreshes root counters
    /// without a provider lookup.
    pub fn current_usage(&mut self, sess: &Session, agent_name: &str) -> Usage {
        self.init_usage_costs(sess);
        // Only the agent that produced the gauge knows its context limit.
        let limit = if self.usage_agent != agent_name {
            0
        } else {
            self.context_limit
        };
        let mut usage = LocalRuntime::session_usage(sess, limit, 0.0);
        let sid = self.session_id.clone();
        self.record_cost(&sid, usage.cost);
        usage.cost = self.total_usage_cost();
        usage
    }

    /// Go `(*Session).retainUsage` (usage.go:75): the event-loop funnel —
    /// only token-usage events reach `record_usage`.
    pub fn retain_usage(&mut self, event: &Event, sess: Option<&Session>) {
        if matches!(event, Event::TokenUsage { .. }) {
            self.record_usage(event, sess);
        }
    }

    /// Go `(*Session).initUsageCosts` (usage.go:54): callers hold the lock;
    /// restored descendants are already included in the root entry.
    fn init_usage_costs(&mut self, sess: &Session) {
        if self.usage_costs.is_empty() {
            let cost = LocalRuntime::session_usage(sess, 0, 0.0).cost;
            let sid = self.session_id.clone();
            self.record_cost(&sid, cost);
        }
    }

    /// Go `(*Session).totalUsageCost` (usage.go:61): clamps like Go's
    /// `min(math.MaxFloat64, total+cost)`.
    pub(crate) fn total_usage_cost(&self) -> f64 {
        self.usage_costs
            .values()
            .fold(0.0, |total, cost| (total + cost).min(f64::MAX))
    }

    /// Go `(*Session).recordCost` (usage.go:69): replaces the per-session
    /// entry; invalid values are dropped.
    fn record_cost(&mut self, sid: &str, cost: f64) {
        if cost >= 0.0 && !cost.is_nan() && !cost.is_infinite() {
            self.usage_costs.insert(sid.to_owned(), cost);
        }
    }
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod usage_tests;
