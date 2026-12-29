//! Go `pkg/tui/service/sessionstate.go`: the shared TUI state store.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use ruagent_core::chat::MessageRole;
use ruagent_runtime::runtime::event::{AgentDetails, Usage};
use ruagent_runtime::session::{Session, TitleOrder, TitleSource};

use crate::styles;
use crate::types::Message;
use crate::userconfig;

/// Go `service.PauseState`: how `/pause` is currently affecting the
/// runtime loop for a session, so the TUI can show whether the system is
/// winding down a roundtrip before pausing or fully paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PauseState {
    /// `PauseNone`: the runtime is not paused.
    #[default]
    None,
    /// `PausePausing`: `/pause` was requested but the runtime is still
    /// finishing the in-flight LLM request and its tool calls.
    Pausing,
    /// `PausePaused`: the runtime has reached an iteration boundary and is
    /// idle until the user resumes.
    Paused,
}

/// Go `service.SessionStateReader`: read-only access to session state.
/// Components that only need to read state depend on this trait rather
/// than the full [`SessionState`], following the principle of least
/// privilege. Go's nil-receiver defaults (`ExpandThinking` → true,
/// `PauseState` → `PauseNone`, `ApplyTitleEvent` → false) are unreachable
/// in Rust: there is no nil receiver for a concrete state.
pub trait SessionStateReader: Send + Sync {
    fn split_diff_view(&self) -> bool;
    fn expand_thinking(&self) -> bool;
    fn yolo_mode(&self) -> bool;
    fn hide_tool_results(&self) -> bool;
    fn current_agent_name(&self) -> String;
    fn previous_message(&self) -> Option<Message>;
    fn session_title(&self) -> String;
    fn available_agents(&self) -> Vec<AgentDetails>;
    fn current_agent(&self) -> AgentDetails;
    fn pause_state(&self) -> PauseState;
}

/// Go `service.SessionState` fields behind one mutex: the state is shared
/// across TUI components (Go holds a `*SessionState`), and every access
/// here is short and synchronous, so a `std::sync::Mutex` never spans an
/// await point.
struct Inner {
    split_diff_view: bool,
    expand_thinking: bool,
    yolo_mode: bool,
    hide_tool_results: bool,
    session_title: String,
    title_order: TitleOrder,

    previous_message: Option<Message>,
    current_agent_name: String,
    available_agents: Vec<AgentDetails>,
    pause_state: PauseState,

    /// `agentUsage`: the latest token-usage snapshot per agent name, fed
    /// by TokenUsageEvents (including sub-sessions and background agent
    /// tasks). It backs the per-agent context display in the sidebar
    /// roster and the agent-details dialog.
    agent_usage: HashMap<String, Usage>,

    /// `sessionCost`/`sessionAgent`: the latest cumulative cost snapshot
    /// per session ID and the agent that most recently emitted usage for
    /// it. Together they back [`SessionState::agent_cost`]: summing the
    /// latest snapshot per distinct session adds multiple sub/background
    /// sessions of one agent without double-counting the repeated
    /// cumulative snapshots a single session emits.
    session_cost: HashMap<String, f64>,
    session_agent: HashMap<String, String>,

    /// Restored-session cost baseline, seeded by
    /// [`SessionState::seed_restored_costs`]: `restored_agent_cost` holds
    /// the per-agent historical totals reconstructed from the restored
    /// session tree, `restored_baseline` the tree's full cost (attributed
    /// and unattributed alike), and `restored_session_id` the restored
    /// root session. Live cumulative snapshots of that root subsume the
    /// whole restored tree, so `agent_cost` counts them only beyond the
    /// baseline; every other live session counts in full.
    restored_session_id: String,
    restored_baseline: f64,
    restored_agent_cost: HashMap<String, f64>,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            split_diff_view: false,
            expand_thinking: false,
            yolo_mode: false,
            hide_tool_results: false,
            session_title: String::new(),
            title_order: TitleOrder::default(),
            previous_message: None,
            current_agent_name: String::new(),
            available_agents: Vec::new(),
            pause_state: PauseState::None,
            agent_usage: HashMap::new(),
            session_cost: HashMap::new(),
            session_agent: HashMap::new(),
            restored_session_id: String::new(),
            restored_baseline: 0.0,
            restored_agent_cost: HashMap::new(),
        }
    }
}

/// Holds shared state across the TUI application: a centralized location
/// for state that needs to be accessible by multiple components.
pub struct SessionState {
    inner: Mutex<Inner>,
}

impl SessionState {
    /// Go `service.NewSessionState`: seeds the view toggles from the
    /// installed user config and, when a session is given, from its
    /// approval flag, tool-result visibility and title.
    pub fn new(session: Option<&Session>) -> Self {
        let interface = userconfig::interface_settings();
        let mut inner = Inner {
            split_diff_view: interface.split_diff_view,
            expand_thinking: interface.expand_thinking,
            ..Inner::default()
        };
        if let Some(s) = session {
            inner.yolo_mode = s.tools_approved;
            inner.hide_tool_results = s.hide_tool_results;
            if !s.title.is_empty() {
                inner.title_order = TitleOrder {
                    version: s.title_version,
                    source: s.title_source,
                    title: s.title.clone(),
                };
                inner.session_title = s.title.clone();
            }
        }
        Self {
            inner: Mutex::new(inner),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn split_diff_view(&self) -> bool {
        self.lock().split_diff_view
    }

    pub fn expand_thinking(&self) -> bool {
        self.lock().expand_thinking
    }

    pub fn set_expand_thinking(&self, expand_thinking: bool) {
        self.lock().expand_thinking = expand_thinking;
    }

    pub fn toggle_split_diff_view(&self) {
        let mut inner = self.lock();
        inner.split_diff_view = !inner.split_diff_view;
    }

    pub fn set_split_diff_view(&self, enabled: bool) {
        self.lock().split_diff_view = enabled;
    }

    pub fn yolo_mode(&self) -> bool {
        self.lock().yolo_mode
    }

    pub fn set_yolo_mode(&self, yolo_mode: bool) {
        self.lock().yolo_mode = yolo_mode;
    }

    pub fn hide_tool_results(&self) -> bool {
        self.lock().hide_tool_results
    }

    pub fn toggle_hide_tool_results(&self) {
        let mut inner = self.lock();
        inner.hide_tool_results = !inner.hide_tool_results;
    }

    pub fn set_hide_tool_results(&self, hide_tool_results: bool) {
        self.lock().hide_tool_results = hide_tool_results;
    }

    pub fn current_agent_name(&self) -> String {
        self.lock().current_agent_name.clone()
    }

    pub fn set_current_agent_name(&self, current_agent_name: impl Into<String>) {
        self.lock().current_agent_name = current_agent_name.into();
    }

    pub fn previous_message(&self) -> Option<Message> {
        self.lock().previous_message.clone()
    }

    pub fn set_previous_message(&self, previous_message: Option<Message>) {
        self.lock().previous_message = previous_message;
    }

    pub fn session_title(&self) -> String {
        self.lock().session_title.clone()
    }

    pub fn set_session_title(&self, session_title: impl Into<String>) {
        let mut inner = self.lock();
        let session_title = session_title.into();
        if session_title.is_empty() {
            inner.title_order = TitleOrder::default();
        }
        inner.session_title = session_title;
    }

    /// Go `ApplyTitleEvent`: applies an incoming [`SessionTitleEvent`] if
    /// not superseded. The runtime's `Event::SessionTitle` carries the
    /// source as a string; build this event with
    /// [`TitleSource::parse`] at the boundary.
    pub fn apply_title_event(&self, ev: &SessionTitleEvent) -> bool {
        if ev.title.is_empty() {
            return false;
        }
        let mut inner = self.lock();
        if !inner.title_order.accept(&ev.title, ev.version, ev.source) {
            return false;
        }
        inner.session_title = ev.title.clone();
        true
    }

    pub fn available_agents(&self) -> Vec<AgentDetails> {
        self.lock().available_agents.clone()
    }

    pub fn set_available_agents(&self, available_agents: Vec<AgentDetails>) {
        let mut inner = self.lock();
        inner.available_agents = available_agents.clone();
        // Go calls the global styles.SetAgentOrder while holding the state;
        // the styles lock is taken inside set_agent_order, so no ordering
        // hazard here (the state mutex is never held across an await).
        let names: Vec<&str> = available_agents.iter().map(|a| a.name.as_str()).collect();
        drop(inner);
        styles::set_agent_order(&names);
    }

    pub fn pause_state(&self) -> PauseState {
        self.lock().pause_state
    }

    pub fn set_pause_state(&self, state: PauseState) {
        self.lock().pause_state = state;
    }

    /// Go `GetCurrentAgent`: the [`AgentDetails`] of the current agent, or
    /// the zero value when the name is unknown.
    pub fn current_agent(&self) -> AgentDetails {
        let inner = self.lock();
        inner
            .available_agents
            .iter()
            .find(|agent| agent.name == inner.current_agent_name)
            .cloned()
            .unwrap_or_default()
    }

    /// Go `SetAgentUsage`: records the latest token-usage snapshot for the
    /// named agent and attributes the session's cumulative cost to it.
    /// Each snapshot carries cumulative totals for the session that emitted
    /// it, so the last write always reflects that session's current context
    /// usage and cost.
    ///
    /// Attribution is last-writer-wins per session: when a session's events
    /// start carrying a different agent name (an in-session handoff), the
    /// whole session's cumulative cost moves to the new agent. The
    /// snapshots carry no per-agent split of a shared session, so this keeps
    /// the total honest (never double-counted) at the price of crediting the
    /// session's earlier spend to the agent that finished it.
    pub fn set_agent_usage(&self, session_id: &str, agent_name: &str, usage: Usage) {
        if agent_name.is_empty() {
            return;
        }
        let mut inner = self.lock();
        let cost = usage.cost;
        inner.agent_usage.insert(agent_name.to_string(), usage);
        if session_id.is_empty() {
            return;
        }
        inner.session_cost.insert(session_id.to_string(), cost);
        inner
            .session_agent
            .insert(session_id.to_string(), agent_name.to_string());
    }

    /// Go `AgentUsage`: the latest token-usage snapshot recorded for the
    /// named agent, and whether one exists (an agent that has not run yet
    /// has none).
    pub fn agent_usage(&self, agent_name: &str) -> (Usage, bool) {
        let inner = self.lock();
        match inner.agent_usage.get(agent_name) {
            Some(usage) => (usage.clone(), true),
            None => (Usage::default(), false),
        }
    }

    /// Go `AgentCost`: the cumulative cost currently attributed to the
    /// named agent — its restored historical total (see
    /// [`SessionState::seed_restored_costs`]) plus every live session
    /// attributed to it — and whether any cost is attributable to it. A
    /// `false` result means none is (the agent never ran and has no
    /// restored spend, or an in-session handoff moved its sessions to
    /// another agent) — distinct from a `true` result with a zero total,
    /// which means the agent ran at no cost.
    pub fn agent_cost(&self, agent_name: &str) -> (f64, bool) {
        let inner = self.lock();
        let (mut total, mut attributed) = match inner.restored_agent_cost.get(agent_name) {
            Some(cost) => (*cost, true),
            None => (0.0, false),
        };
        for (id, owner) in &inner.session_agent {
            if owner != agent_name {
                continue;
            }
            let mut cost = inner.session_cost[id];
            if id == &inner.restored_session_id {
                // Live snapshots of the restored root are cumulative over
                // the whole restored tree (own + embedded sub-session
                // costs): only the spend beyond the restored baseline is
                // new.
                cost = (cost - inner.restored_baseline).max(0.0);
            }
            total += cost;
            attributed = true;
        }
        (total, attributed)
    }

    /// Go `SeedRestoredCosts`: resets the per-agent usage/cost state and
    /// installs the per-agent historical cost reconstructed from a restored
    /// session's tree: per-message costs summed by agent name, recursing
    /// into embedded sub-sessions. Replace semantics keep repeated loads and
    /// session switches honest — nothing recorded for a previously shown
    /// session survives. Costs that carry no agent identity (compaction
    /// summaries, agent-less messages) are deliberately left unattributed:
    /// they stay part of the aggregate baseline but never appear on an
    /// agent. Per-agent context snapshots are not fabricated either; every
    /// agent reads as unknown until it runs again.
    pub fn seed_restored_costs(&self, session: Option<&Session>) {
        let mut inner = self.lock();
        inner.agent_usage = HashMap::new();
        inner.session_cost = HashMap::new();
        inner.session_agent = HashMap::new();
        inner.restored_session_id = String::new();
        inner.restored_baseline = 0.0;
        inner.restored_agent_cost = HashMap::new();
        let Some(sess) = session else {
            return;
        };
        let mut costs = HashMap::new();
        collect_agent_costs(sess, &mut costs);
        inner.restored_session_id = sess.id.clone();
        inner.restored_baseline = sess.total_cost();
        inner.restored_agent_cost = costs;
    }
}

/// Go `collectAgentCosts`: sums the persisted per-message costs by agent
/// name across the session tree, mirroring the `/cost` dialog's
/// per-message aggregation: only non-system messages with usage data count
/// (so an agent that ran at zero cost is attributed $0, distinct from
/// never-ran), and messages without an agent name stay unattributed.
/// Persisted evaluator records count for their agent when priced; an
/// unpriced or agent-less record stays unattributed.
fn collect_agent_costs(session: &Session, costs: &mut HashMap<String, f64>) {
    for item in &session.messages {
        if let Some(msg) = &item.message {
            if msg.agent_name.is_empty()
                || msg.message.role == MessageRole::System
                || msg.message.usage.is_none()
            {
                continue;
            }
            *costs.entry(msg.agent_name.clone()).or_insert(0.0) += msg.message.cost;
        } else if let Some(e) = &item.evaluation {
            if let (false, Some(cost)) = (e.agent_name.is_empty(), e.cost) {
                *costs.entry(e.agent_name.clone()).or_insert(0.0) += cost;
            }
        } else if let Some(sub) = &item.sub_session {
            collect_agent_costs(sub, costs);
        }
    }
}

/// Go `runtime.SessionTitleEvent` (the TUI-facing slice: agent context and
/// the wire `Type` tag are not state the TUI reads here). The runtime's
/// `Event::SessionTitle` keeps the source as a string; convert with
/// [`TitleSource::parse`] when building this event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTitleEvent {
    pub session_id: String,
    pub title: String,
    pub version: i64,
    pub source: TitleSource,
}

impl SessionStateReader for SessionState {
    fn split_diff_view(&self) -> bool {
        SessionState::split_diff_view(self)
    }

    fn expand_thinking(&self) -> bool {
        SessionState::expand_thinking(self)
    }

    fn yolo_mode(&self) -> bool {
        SessionState::yolo_mode(self)
    }

    fn hide_tool_results(&self) -> bool {
        SessionState::hide_tool_results(self)
    }

    fn current_agent_name(&self) -> String {
        SessionState::current_agent_name(self)
    }

    fn previous_message(&self) -> Option<Message> {
        SessionState::previous_message(self)
    }

    fn session_title(&self) -> String {
        SessionState::session_title(self)
    }

    fn available_agents(&self) -> Vec<AgentDetails> {
        SessionState::available_agents(self)
    }

    fn current_agent(&self) -> AgentDetails {
        SessionState::current_agent(self)
    }

    fn pause_state(&self) -> PauseState {
        SessionState::pause_state(self)
    }
}
