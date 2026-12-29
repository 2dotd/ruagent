//! Port of docker-agent `pkg/runtime/budget.go`.
//!
//! Run budgets: cumulative cost / token / active-time ceilings shared by
//! every agent in a run. The tracker is clock-free (callers pass the
//! turn's active duration); wall-clock comes from the runtime's injected
//! clock at the wiring sites.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_config::GoDuration;
use ruagent_config::latest::BudgetConfig;
use ruagent_core::Context;
use ruagent_core::chat::{MessageRole, Usage, UsageAttempt};

use super::event::{Event, EventSink};
use super::local::LocalRuntime;
use super::loop_steps::IterationDecision;
use crate::agent::Agent;
use crate::session::SharedSession;

/// Go `budgetLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetLimit {
    Cost,
    Tokens,
    Time,
}

impl BudgetLimit {
    pub fn as_str(self) -> &'static str {
        match self {
            BudgetLimit::Cost => "max_cost",
            BudgetLimit::Tokens => "max_tokens",
            BudgetLimit::Time => "max_time",
        }
    }
}

/// Go `budgetTracker`.
pub struct BudgetTracker {
    max_cost: f64,
    max_tokens: i64,
    max_time: Duration,
    mu: Mutex<TrackerState>,
}

struct TrackerState {
    cost: f64,
    tokens: i64,
    active: Duration,
    unpriced: bool,
    per_agent: HashMap<String, AgentSpend>,
}

#[derive(Default)]
struct AgentSpend {
    cost: f64,
    tokens: i64,
    active: Duration,
}

/// Go `newBudgetTracker`: a config with no ceilings leaves the run
/// unbudgeted (`None`).
pub fn new_budget_tracker(cfg: Option<&BudgetConfig>) -> Option<BudgetTracker> {
    if BudgetConfig::is_zero(cfg) {
        return None;
    }
    let cfg = cfg?;
    Some(BudgetTracker {
        max_cost: cfg.max_cost,
        max_tokens: cfg.max_tokens,
        max_time: cfg.max_time.to_std(),
        mu: Mutex::new(TrackerState {
            cost: 0.0,
            tokens: 0,
            active: Duration::ZERO,
            unpriced: false,
            per_agent: HashMap::new(),
        }),
    })
}

impl BudgetTracker {
    /// Go `record`.
    pub fn record(
        &self,
        agent_name: &str,
        usage: Option<&Usage>,
        cost: Option<f64>,
        active: Duration,
    ) {
        self.record_spend(agent_name, usage, cost, active, false)
    }

    /// Go `recordSpend`.
    pub fn record_spend(
        &self,
        agent_name: &str,
        usage: Option<&Usage>,
        cost: Option<f64>,
        active: Duration,
        unknown: bool,
    ) {
        let mut st = self.mu.lock().unwrap();

        let mut add_tokens = 0i64;
        if let Some(usage) = usage {
            for tokens in [
                usage.input_tokens,
                usage.cached_input_tokens,
                usage.cache_write_tokens,
                usage.output_tokens,
            ] {
                add_tokens = add_budget_tokens(add_tokens, tokens);
            }
            st.tokens = add_budget_tokens(st.tokens, add_tokens);
        }
        let mut add_cost = 0f64;
        match cost {
            Some(c) => {
                add_cost = c;
                if (st.cost + add_cost).is_infinite() {
                    st.unpriced = true;
                }
                st.cost = (st.cost + add_cost).min(f64::MAX);
            }
            None if usage.is_some() || unknown => {
                st.unpriced = true;
            }
            None => {}
        }

        if active > Duration::ZERO {
            st.active += active;
        }

        let spend = st.per_agent.entry(agent_name.to_string()).or_default();
        spend.cost = (spend.cost + add_cost).min(f64::MAX);
        spend.tokens = add_budget_tokens(spend.tokens, add_tokens);
        if active > Duration::ZERO {
            spend.active += active;
        }
    }

    /// Go `snapshot`.
    pub fn snapshot(&self) -> BudgetSnapshot {
        let st = self.mu.lock().unwrap();
        BudgetSnapshot {
            cost: st.cost,
            max_cost: self.max_cost,
            tokens: st.tokens,
            max_tokens: self.max_tokens,
            elapsed: st.active,
            max_time: self.max_time,
            unpriced: st.unpriced,
            per_agent: per_agent_spend(&st.per_agent),
        }
    }

    /// Go `exceeded`: cost first, then tokens, then time; `>=` trips on the
    /// exact limit.
    pub fn exceeded(&self) -> Option<BudgetBreach> {
        let st = self.mu.lock().unwrap();
        if self.max_cost > 0.0 && st.cost >= self.max_cost {
            return Some(BudgetBreach {
                budget: String::new(),
                limit: BudgetLimit::Cost,
                used: format_usd(st.cost),
                max: format_usd(self.max_cost),
            });
        }
        if self.max_tokens > 0 && st.tokens >= self.max_tokens {
            return Some(BudgetBreach {
                budget: String::new(),
                limit: BudgetLimit::Tokens,
                used: format!("{} tokens", st.tokens),
                max: format!("{} tokens", self.max_tokens),
            });
        }
        if self.max_time > Duration::ZERO && st.active >= self.max_time {
            return Some(BudgetBreach {
                budget: String::new(),
                limit: BudgetLimit::Time,
                used: round_to_second(st.active),
                max: GoDuration(i64::try_from(self.max_time.as_nanos()).unwrap_or(i64::MAX))
                    .to_string(),
            });
        }
        None
    }

    /// Go `unpricedSpend`: only a problem while a cost ceiling is set.
    pub fn unpriced_spend(&self) -> bool {
        let st = self.mu.lock().unwrap();
        st.unpriced && self.max_cost > 0.0
    }
}

/// Go `addBudgetTokens`: saturate consumption counters so overflow cannot
/// turn spend into credit.
pub fn add_budget_tokens(total: i64, tokens: i64) -> i64 {
    if tokens <= 0 {
        return total;
    }
    total.checked_add(tokens).unwrap_or(i64::MAX)
}

/// Go `budgetSnapshot`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BudgetSnapshot {
    pub cost: f64,
    pub max_cost: f64,
    pub tokens: i64,
    pub max_tokens: i64,
    pub elapsed: Duration,
    pub max_time: Duration,
    pub unpriced: bool,
    pub per_agent: Vec<AgentBudgetSpend>,
}

/// Go `agentBudgetSpend`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentBudgetSpend {
    pub agent_name: String,
    pub cost: f64,
    pub tokens: i64,
    pub active: Duration,
}

/// Go `perAgentSpendLocked`: biggest spender first (cost, then tokens,
/// then name).
fn per_agent_spend(per_agent: &HashMap<String, AgentSpend>) -> Vec<AgentBudgetSpend> {
    if per_agent.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<AgentBudgetSpend> = per_agent
        .iter()
        .map(|(name, s)| AgentBudgetSpend {
            agent_name: name.clone(),
            cost: s.cost,
            tokens: s.tokens,
            active: s.active,
        })
        .collect();
    out.sort_by(|a, b| {
        b.cost
            .partial_cmp(&a.cost)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(b.tokens.cmp(&a.tokens))
            .then(a.agent_name.cmp(&b.agent_name))
    });
    out
}

/// Go `budgetBreach`.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetBreach {
    /// Which budget tripped: [`RUN_BUDGET_NAME`] or a `budgets:` key. Set
    /// by [`BudgetSet::exceeded_for`]; empty on a bare tracker breach.
    pub budget: String,
    pub limit: BudgetLimit,
    pub used: String,
    pub max: String,
}

impl BudgetBreach {
    /// Go `Message`.
    pub fn message(&self) -> String {
        format!(
            "Execution stopped after reaching the configured {} limit (used {} of {}).",
            self.config_path(),
            self.used,
            self.max
        )
    }

    /// Go `configPath`.
    pub fn config_path(&self) -> String {
        if self.budget.is_empty() || self.budget == RUN_BUDGET_NAME {
            format!("budget.{}", self.limit.as_str())
        } else {
            format!("budgets.{}.{}", self.budget, self.limit.as_str())
        }
    }
}

/// Go `formatUSD`.
pub fn format_usd(v: f64) -> String {
    if v < 0.0 {
        return format!("-{}", format_usd(-v));
    }
    if v < 0.0001 {
        return "$0.00".to_string();
    }
    if v < 0.01 {
        return format!("${:.4}", v);
    }
    format!("${:.2}", v)
}

/// Go `active.Round(time.Second)`, formatted Go-style ("11m0s").
fn round_to_second(active: Duration) -> String {
    let ns = active.as_nanos();
    let rounded = ((ns + 500_000_000) / 1_000_000_000) * 1_000_000_000;
    GoDuration(rounded.min(i64::MAX as u128) as i64).to_string()
}

/// Go `runBudgetName`.
pub const RUN_BUDGET_NAME: &str = "run";

/// Go `budgetSet`: the trackers a run spends from, run-wide first then
/// named budgets alphabetically.
pub struct BudgetSet {
    trackers: BTreeMap<String, BudgetTracker>,
    agent_budgets: BTreeMap<String, Vec<String>>,
    order: Vec<String>,
}

/// Go `namedTracker`.
pub struct NamedTracker<'a> {
    pub name: &'a str,
    pub tracker: &'a BudgetTracker,
}

impl BudgetSet {
    /// Go `budgetsFor`: declared budgets first (run-wide included), else
    /// the run-wide budget alone.
    pub fn budgets_for(&self, agent_name: &str) -> Vec<NamedTracker<'_>> {
        let names = match self.agent_budgets.get(agent_name) {
            Some(names) if !names.is_empty() => names,
            _ => {
                return match self.trackers.get(RUN_BUDGET_NAME) {
                    Some(t) => vec![NamedTracker {
                        name: RUN_BUDGET_NAME,
                        tracker: t,
                    }],
                    None => Vec::new(),
                };
            }
        };
        names
            .iter()
            .filter_map(|n| {
                self.trackers.get(n).map(|tracker| NamedTracker {
                    name: n.as_str(),
                    tracker,
                })
            })
            .collect()
    }

    /// Go `all`: every tracker in snapshot order.
    pub fn all(&self) -> Vec<NamedTracker<'_>> {
        self.order
            .iter()
            .filter_map(|n| {
                self.trackers.get(n).map(|tracker| NamedTracker {
                    name: n.as_str(),
                    tracker,
                })
            })
            .collect()
    }

    /// Go `exceededFor`: first breach across the agent's budgets, with the
    /// budget name stamped onto the breach.
    pub fn exceeded_for(&self, agent_name: &str) -> Option<BudgetBreach> {
        for nt in self.budgets_for(agent_name) {
            if let Some(mut br) = nt.tracker.exceeded() {
                br.budget = nt.name.to_string();
                return Some(br);
            }
        }
        None
    }

    /// Go `unpricedSpend`.
    pub fn unpriced_spend(&self) -> bool {
        self.all().iter().any(|nt| nt.tracker.unpriced_spend())
    }

    /// Go `snapshot`.
    pub fn snapshot(&self) -> Vec<NamedBudgetSnapshot> {
        let all = self.all();
        if all.is_empty() {
            return Vec::new();
        }
        all.iter()
            .map(|nt| NamedBudgetSnapshot {
                name: nt.name.to_string(),
                snapshot: nt.tracker.snapshot(),
            })
            .collect()
    }
}

/// Go `namedBudgetSnapshot`.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedBudgetSnapshot {
    pub name: String,
    pub snapshot: BudgetSnapshot,
}

/// Go `newBudgetSet`: named budgets are created only when referenced by
/// some agent; an empty result is `None`.
pub fn new_budget_set(
    run_budget: Option<&BudgetConfig>,
    named: &BTreeMap<String, BudgetConfig>,
    agent_budgets: &BTreeMap<String, Vec<String>>,
) -> Option<BudgetSet> {
    let mut s = BudgetSet {
        trackers: BTreeMap::new(),
        agent_budgets: BTreeMap::new(),
        order: Vec::new(),
    };
    if let Some(t) = new_budget_tracker(run_budget) {
        s.trackers.insert(RUN_BUDGET_NAME.to_string(), t);
        s.order.push(RUN_BUDGET_NAME.to_string());
    }

    let mut referenced: Vec<String> = agent_budgets
        .values()
        .flatten()
        .cloned()
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    referenced.sort();
    for n in referenced {
        let Some(cfg) = named.get(&n) else {
            continue;
        };
        if let Some(t) = new_budget_tracker(Some(cfg)) {
            s.trackers.insert(n.clone(), t);
            s.order.push(n);
        }
    }

    for (agent_name, names) in agent_budgets {
        let mut list = Vec::with_capacity(names.len() + 1);
        if s.trackers.contains_key(RUN_BUDGET_NAME) {
            list.push(RUN_BUDGET_NAME.to_string());
        }
        for n in names {
            if s.trackers.contains_key(n) {
                list.push(n.clone());
            }
        }
        s.agent_budgets.insert(agent_name.clone(), list);
    }

    if s.trackers.is_empty() {
        return None;
    }
    Some(s)
}

/// Go `budgetUsage`: attempts replace the terminal usage when present.
/// Deviation: the Rust `StreamResult` does not carry `usage_attempts` yet
/// (streaming.rs module doc), so the run loop passes an empty slice.
pub fn budget_usage(usage: Option<&Usage>, attempts: &[UsageAttempt]) -> Option<Usage> {
    if attempts.is_empty() {
        return usage.cloned();
    }
    let mut total = Usage::default();
    for attempt in attempts {
        total.input_tokens = add_budget_tokens(total.input_tokens, attempt.input_tokens);
        total.output_tokens = add_budget_tokens(total.output_tokens, attempt.output_tokens);
        total.cached_input_tokens =
            add_budget_tokens(total.cached_input_tokens, attempt.cached_input_tokens);
        total.cache_write_tokens =
            add_budget_tokens(total.cache_write_tokens, attempt.cache_write_tokens);
    }
    Some(total)
}

/// Go `unpricedSpendWarning`.
pub const UNPRICED_SPEND_WARNING: &str = "This run has a max_cost limit, but some model or evaluator spend is unknown and the runtime cannot price it, \
so that spend does not count against the limit. Set a model- or evaluator-level `cost:` block when rates are missing; requests without usage cannot be priced.";

impl LocalRuntime {
    /// Go `ensureBudget` (budget.go:350): installs the run's budget once.
    /// Sub-sessions share the root's tracker, so they never re-install.
    pub fn ensure_budget(&self) {
        let mut g = self.inner.budget.lock().unwrap();
        if g.started {
            return;
        }
        g.started = true;
        g.set = new_budget_set(
            self.inner.budget_cfg.as_ref(),
            &self.inner.budgets_cfg,
            &self.inner.agent_budgets,
        )
        .map(Arc::new);
    }

    /// Go `currentBudget`.
    pub fn current_budget(&self) -> Option<Arc<BudgetSet>> {
        self.inner.budget.lock().unwrap().set.clone()
    }

    /// Go `enforceBudget` (budget.go:366): emit the stop marker, notify,
    /// then record the canonical stop message.
    pub async fn enforce_budget(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        events: &EventSink,
    ) -> IterationDecision {
        let Some(breach) = self.current_budget().and_then(|s| s.exceeded_for(a.name())) else {
            return IterationDecision::Continue;
        };
        let sid = sess.read().unwrap().id.clone();

        tracing::info!(
            agent = a.name(),
            session_id = %sid,
            budget = %breach.budget,
            limit = breach.limit.as_str(),
            used = %breach.used,
            max = %breach.max,
            "Run budget exceeded"
        );

        // Build the stop message first so the budget_exceeded event and the
        // session share one canonical message: message_added is not
        // serialized, so the event's stop_message is what JSON consumers
        // rebuild it from.
        let stop_msg = ruagent_core::chat::Message {
            role: MessageRole::Assistant,
            content: breach.message(),
            created_at: self.now_rfc3339(),
            ..Default::default()
        };

        events.emit(Event::budget_exceeded(
            &sid,
            a.name(),
            &breach,
            Some(&stop_msg),
        ));
        self.notify_budget_exceeded(ctx, a, &sid, &breach.message())
            .await;
        self.add_agent_message(sess, a, stop_msg, events).await;

        IterationDecision::Stop
    }

    /// Go `budget_exceeded_for` seam (evaluator_usage.go:46): the breach
    /// message an accounted evaluator fails closed with.
    pub fn budget_exceeded_for(&self, agent: &str) -> Option<String> {
        self.current_budget()
            .and_then(|s| s.exceeded_for(agent))
            .map(|b| b.message())
    }

    /// Go `recordBudget` (budget.go:416).
    #[allow(clippy::too_many_arguments)]
    pub fn record_budget(
        &self,
        sess: &SharedSession,
        a: &Agent,
        usage: Option<&Usage>,
        cost: Option<f64>,
        active: Duration,
        events: &EventSink,
    ) {
        self.record_budget_spend(sess, a, usage, cost, active, events, false)
    }

    /// Go `recordBudgetSpend` (budget.go:434): charge every budget the
    /// agent draws on, warn once on the unpriced transition, then emit the
    /// run's budget snapshot.
    #[allow(clippy::too_many_arguments)]
    pub fn record_budget_spend(
        &self,
        sess: &SharedSession,
        a: &Agent,
        usage: Option<&Usage>,
        cost: Option<f64>,
        active: Duration,
        events: &EventSink,
        unknown: bool,
    ) {
        let Some(s) = self.current_budget() else {
            return;
        };
        let targets = s.budgets_for(a.name());
        if targets.is_empty() {
            return;
        }

        let warn_unpriced = !s.unpriced_spend();
        for nt in &targets {
            nt.tracker
                .record_spend(a.name(), usage, cost, active, unknown);
        }
        if warn_unpriced && s.unpriced_spend() {
            events.emit(Event::warning(UNPRICED_SPEND_WARNING, a.name()));
        }
        let sid = sess.read().unwrap().id.clone();
        events.emit(Event::budget_usage(&sid, a.name(), &s.snapshot()));
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod wiring_tests;
