//! Port of docker-agent `pkg/runtime/inspection/inspection.go`:
//! side-effect-free views of agents and toolsets.
//!
//! Deviations:
//! - Go's `ts.(*tools.StartableToolSet)` (outermost only) becomes
//!   `as_cap::<StartableToolSet>`, which likewise checks only the given
//!   toolset, not its wrapper chain; Go's `tools.As` becomes `as_`.
//! - `StartableToolSet::try_state` is async in Rust (its lock is async),
//!   so [`toolset_status`] and [`Service::agent_config_info`] are async.
//! - `Service` borrows the team (Go holds a `*team.Team`); Go limits are
//!   `int`, Rust keeps the agent's `i32`.
//! - Go's nil sub-agent/handoff/fallback entries are unrepresentable
//!   (`Arc`s are never null), so those nil checks have no counterpart.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use ruagent_config::latest::AgentConfig;
use ruagent_core::context::Context;
use ruagent_core::tools::{as_cap, ToolSet};
use ruagent_tools::capabilities::{Kinder, Restartable};
use ruagent_tools::graph::as_;
use ruagent_tools::lifecycle::State;
use ruagent_tools::named::{describe_toolset, get_name};
use ruagent_tools::startable::StartableToolSet;
use ruagent_tools::status::{Statable, ToolsetStatus};

use super::capabilities::{capabilities, ExecutionCapabilities};
use crate::agent::Agent;
use crate::team::Team;

/// Go `Service`: reads a team without starting toolsets or execution
/// drivers.
pub struct Service<'a> {
    pub team: &'a Team,
    pub current_agent: String,
}

/// Go `ToolsetState`: the coarse lifecycle bucket the agent inspector
/// renders as a status glyph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolsetState {
    #[default]
    Started,
    Stopped,
    Error,
}

impl ToolsetState {
    /// Go's string value ("started", "stopped", "error").
    pub fn as_str(self) -> &'static str {
        match self {
            ToolsetState::Started => "started",
            ToolsetState::Stopped => "stopped",
            ToolsetState::Error => "error",
        }
    }
}

/// Go `ToolsetDetail`: one configured toolset for the agent inspector.
/// `tools` holds the live tool names when started, otherwise the declared
/// `tools:` allow-list, and is empty when neither is available.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolsetDetail {
    pub name: String,
    pub kind: String,
    pub state: ToolsetState,
    pub tools: Vec<String>,
}

/// Go `AgentConfigInfo`: the static-plus-live dataset behind the read-only
/// agent inspector. Static parts come from the resolved agent and retained
/// config without starting any toolset; live parts reflect the running
/// team. Unknown agents yield the default value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentConfigInfo {
    /// Sub-agent names, sorted.
    pub sub_agents: Vec<String>,
    /// Handoff target names, sorted.
    pub handoffs: Vec<String>,
    /// Fallback model ids ("provider/model"), in priority order.
    pub fallbacks: Vec<String>,
    /// Configured skill names (inline + included + used), sorted.
    pub skills: Vec<String>,
    pub max_iterations: i32,
    pub num_history_items: i32,
    pub max_consecutive_tool_calls: i32,
    /// Enabled option flags (add-date, redact-secrets, ...).
    pub options: Vec<String>,
    /// Per-toolset live state + tools, in declaration order.
    pub toolsets: Vec<ToolsetDetail>,
    /// True when this is the live current agent.
    pub is_current: bool,
    pub execution_capabilities: Option<ExecutionCapabilities>,
}

impl Service<'_> {
    /// Go `AgentConfigInfo`: the named agent's inspector dataset. Reads live
    /// tool names only from already-started toolsets (never starting one),
    /// so it is safe for any agent whether or not it has run.
    pub async fn agent_config_info(&self, ctx: &Context, agent_name: &str) -> AgentConfigInfo {
        let Ok(a) = self.team.agent(agent_name) else {
            return AgentConfigInfo::default();
        };
        let cfg = self.team.agent_config(agent_name);

        let sub_agents: Vec<String> = a
            .sub_agents()
            .iter()
            .map(|s| s.name().to_string())
            .collect();
        let handoffs: Vec<String> = a.handoffs().iter().map(|h| h.name().to_string()).collect();
        let fallbacks: Vec<String> = a
            .fallback_models()
            .iter()
            .map(|p| p.id().to_string())
            .collect();

        AgentConfigInfo {
            sub_agents: unique_names(sub_agents, true),
            handoffs: unique_names(handoffs, true),
            fallbacks: unique_names(fallbacks, false),
            skills: cfg.map(config_skill_names).unwrap_or_default(),
            max_iterations: a.max_iterations(),
            num_history_items: a.num_history_items(),
            max_consecutive_tool_calls: a.max_consecutive_tool_calls(),
            options: agent_option_flags(&a, cfg),
            toolsets: toolset_details(ctx, &a, cfg).await,
            is_current: self.current_agent == agent_name,
            execution_capabilities: capabilities(Some(&a)),
        }
    }
}

/// Go `agentOptionFlags`: the agent's enabled boolean options as stable,
/// hyphenated display names. Code-mode is only knowable from the retained
/// config because the runtime folds it into a single wrapper toolset.
pub(super) fn agent_option_flags(a: &Agent, cfg: Option<&AgentConfig>) -> Vec<String> {
    let mut opts = Vec::new();
    if a.add_date() {
        opts.push("add-date".to_string());
    }
    if a.add_environment_info() {
        opts.push("add-environment-info".to_string());
    }
    if a.redact_secrets() {
        opts.push("redact-secrets".to_string());
    }
    if cfg.is_some_and(|c| c.code_mode_tools) {
        opts.push("code-mode-tools".to_string());
    }
    opts
}

/// Go `configSkillNames`: inline skill names, the include allow-list, and
/// referenced skill groups. Skills auto-discovered from sources are not
/// enumerated because that would require loading them from disk.
pub(super) fn config_skill_names(cfg: &AgentConfig) -> Vec<String> {
    let names = cfg
        .skills
        .inline
        .iter()
        .map(|s| s.name.clone())
        .chain(cfg.skills.include.iter().cloned())
        .chain(cfg.use_skills.iter().cloned())
        .collect();
    unique_names(names, true)
}

/// Go `toolsetDetails`: one detail per live toolset of the agent.
pub(super) async fn toolset_details(
    ctx: &Context,
    a: &Agent,
    cfg: Option<&AgentConfig>,
) -> Vec<ToolsetDetail> {
    let tool_sets = a.tool_sets();
    if tool_sets.is_empty() {
        return Vec::new();
    }
    let declared = cfg.map(declared_tool_names).unwrap_or_default();
    let mut infos = Vec::with_capacity(tool_sets.len());
    for ts in &tool_sets {
        let status = toolset_status(ts).await;
        let tools = match started_tool_names(ctx, ts).await {
            Some(live) => live,
            None => declared.get(&status.name).cloned().unwrap_or_default(),
        };
        infos.push(ToolsetDetail {
            name: status.name,
            kind: status.kind,
            state: toolset_state_bucket(status.state),
            tools,
        });
    }
    infos
}

/// Go `toolsetStateBucket`: Failed is the only error state; Stopped
/// (including not-yet-started) is stopped; everything else reads as
/// started/serving.
pub(super) fn toolset_state_bucket(s: State) -> ToolsetState {
    match s {
        State::FAILED => ToolsetState::Error,
        State::STOPPED => ToolsetState::Stopped,
        _ => ToolsetState::Started,
    }
}

/// Go `startedToolNames`: live tool names of a started toolset; `None` for
/// a not-yet-started toolset or one whose start is in flight, so callers can
/// fall back to the declared allow-list without blocking.
pub(super) async fn started_tool_names(
    ctx: &Context,
    ts: &Arc<dyn ToolSet>,
) -> Option<Vec<String>> {
    let s = as_::<StartableToolSet>(ts)?;
    if !s.try_state().await.0 {
        return None;
    }
    let tools = s.tools(ctx).await.ok()?;
    Some(
        tools
            .into_iter()
            .map(|t| t.name)
            .filter(|n| !n.is_empty())
            .collect(),
    )
}

/// Go `declaredToolNames`: each configured toolset's display name (the
/// registry's `cmp.Or(name, type)`) to its declared allow-list. Toolsets
/// with no explicit allow-list are omitted.
pub(super) fn declared_tool_names(cfg: &AgentConfig) -> HashMap<String, Vec<String>> {
    cfg.toolsets
        .iter()
        .filter_map(|t| {
            let key = if t.name.is_empty() {
                &t.r#type
            } else {
                &t.name
            };
            (!key.is_empty() && !t.tools.is_empty()).then(|| (key.clone(), t.tools.clone()))
        })
        .collect()
}

/// Go `UniqueNames`: drops empty entries and de-duplicates, keeping
/// first-seen order unless `sorted`, which orders case-insensitively.
pub fn unique_names(names: Vec<String>, sorted: bool) -> Vec<String> {
    let mut seen = HashSet::with_capacity(names.len());
    let mut out: Vec<String> = names
        .into_iter()
        .filter(|n| !n.is_empty() && seen.insert(n.clone()))
        .collect();
    if sorted {
        out.sort_by_key(|n| n.to_lowercase());
    }
    out
}

/// Go `ToolsetStatus`: a status snapshot for `ts`; `as_` walks the wrapper
/// chain so Statable/Kinder can live anywhere in the stack.
pub async fn toolset_status(ts: &Arc<dyn ToolSet>) -> ToolsetStatus {
    let mut status = ToolsetStatus {
        description: describe_toolset(ts),
        ..Default::default()
    };
    if let Some(kinder) = as_::<dyn Kinder>(ts) {
        status.kind = kinder.kind();
    }
    if let Some(statable) = as_::<dyn Statable>(ts) {
        let info = statable.state();
        status.state = info.state;
        status.last_error = info.last_error;
        status.restart_count = info.restart_count;
    } else {
        // Toolsets without a supervisor are considered ready by default;
        // the startable wrapper would have surfaced a failed start earlier.
        status.state = lifecycle_state_for_unsupervised(ts).await;
    }
    status.restartable = match as_cap::<StartableToolSet>(ts) {
        Some(startable) => startable.can_restart(),
        None => as_::<dyn Restartable>(ts).is_some(),
    };
    status.name = toolset_name(ts, &status.description);
    status
}

/// Go `lifecycleStateForUnsupervised`: the startable wrapper's own
/// non-blocking probe, so a toolset still starting (e.g. RAG indexing)
/// never stalls a status caller.
pub(super) async fn lifecycle_state_for_unsupervised(ts: &Arc<dyn ToolSet>) -> State {
    let Some(s) = as_cap::<StartableToolSet>(ts) else {
        return State::READY;
    };
    match s.try_state().await {
        (_, true) => State::STARTING,
        (false, _) => State::STOPPED,
        _ => State::READY,
    }
}

/// Go `ToolsetName`: the first `Named` down the wrapper chain, else
/// `fallback` (the description).
pub fn toolset_name(ts: &Arc<dyn ToolSet>, fallback: &str) -> String {
    let name = get_name(ts);
    if name.is_empty() {
        fallback.to_string()
    } else {
        name
    }
}
