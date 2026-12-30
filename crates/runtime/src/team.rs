//! Port of docker-agent `pkg/team/team.go` (`Dispose`/`ForWorkingDir`/
//! `StopToolSets` live in `team/workspace.rs`).

mod workspace;

use std::collections::HashMap;
use std::sync::Arc;

use ruagent_config::latest::{AgentConfig, SafetyMode};
use ruagent_core::{Context, Error, Result};
use ruagent_platform::evaluator::Evaluator;
use ruagent_tools::errors::join;
use ruagent_tools::permissions::Checker;

use crate::agent::Agent;

const NO_AGENTS: &str =
    "no agents loaded; ensure your agent configuration defines at least one agent";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentInfo {
    pub name: String,
    pub description: String,
    pub provider: String,
    pub model: String,
}

#[derive(Default, Clone)]
pub struct Team {
    agents: Vec<Arc<Agent>>,
    /// Go `linkedAgents` (team.go:23): agents reachable from members but not
    /// listed as members themselves (imported agents linking into the team).
    /// Only `ForWorkingDir` populates it.
    linked_agents: Vec<Arc<Agent>>,
    /// Go `permissions *permissions.Checker` (team.go:21): nil when unset.
    permissions: Option<Checker>,
    /// Go `evaluators map[string]evaluator.Evaluator` (team.go:25): nil map
    /// means "not retained"; an empty Rust map answers `None` identically.
    evaluators: HashMap<String, Arc<dyn Evaluator>>,
    /// Go `agentConfigs map[string]latest.AgentConfig` (team.go:34): nil map
    /// means "not retained"; an empty Rust map answers `None` identically.
    agent_configs: HashMap<String, AgentConfig>,
    /// Go `runtimeSafety latest.SafetyMode` (team.go:28): empty when the
    /// config declares none.
    runtime_safety: SafetyMode,
}

/// Manual: `Arc<dyn Evaluator>` is not `Debug`. Evaluators show as sorted
/// names only — the trait objects carry no useful debug surface.
impl std::fmt::Debug for Team {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut names: Vec<&str> = self.evaluators.keys().map(String::as_str).collect();
        names.sort_unstable();
        f.debug_struct("Team")
            .field(
                "agents",
                &self.agents.iter().map(|a| a.name()).collect::<Vec<_>>(),
            )
            .field("linked_agents", &self.linked_agents.len())
            .field("permissions", &self.permissions)
            .field("evaluators", &names)
            .field("agent_configs", &self.agent_configs.len())
            .field("runtime_safety", &self.runtime_safety)
            .finish()
    }
}

impl Team {
    pub fn new(agents: Vec<Arc<Agent>>) -> Self {
        Self {
            agents,
            linked_agents: Vec::new(),
            permissions: None,
            evaluators: HashMap::new(),
            agent_configs: HashMap::new(),
            runtime_safety: SafetyMode::default(),
        }
    }

    pub fn agent_names(&self) -> Vec<String> {
        self.agents.iter().map(|a| a.name().to_string()).collect()
    }

    pub fn agents(&self) -> &[Arc<Agent>] {
        &self.agents
    }

    pub fn agents_info(&self) -> Vec<AgentInfo> {
        self.agents
            .iter()
            .map(|a| {
                let (provider, model) = a
                    .configured_models()
                    .first()
                    .map(|m| {
                        let id = m.id();
                        (id.provider, id.model)
                    })
                    .unwrap_or_default();
                AgentInfo {
                    name: a.name().into(),
                    description: a.description().into(),
                    provider,
                    model,
                }
            })
            .collect()
    }

    /// The agent named "root" (pre-v4 convention), else the first agent.
    pub fn default_agent(&self) -> Result<Arc<Agent>> {
        if self.agents.is_empty() {
            return Err(Error::Config(NO_AGENTS.into()));
        }
        Ok(self
            .agents
            .iter()
            .find(|a| a.name() == "root")
            .unwrap_or(&self.agents[0])
            .clone())
    }

    pub fn agent(&self, name: &str) -> Result<Arc<Agent>> {
        if self.agents.is_empty() {
            return Err(Error::Config(NO_AGENTS.into()));
        }
        self.agents
            .iter()
            .find(|a| a.name() == name)
            .cloned()
            .ok_or_else(|| {
                Error::Config(format!(
                    "agent not found: {name} (available agents: {})",
                    self.agent_names().join(", ")
                ))
            })
    }

    pub fn agent_or_default(&self, name: &str) -> Result<Arc<Agent>> {
        if name.is_empty() {
            self.default_agent()
        } else {
            self.agent(name)
        }
    }

    pub fn size(&self) -> usize {
        self.agents.len()
    }

    /// Go `Team.StopToolSets` (team.go:163): stop the toolsets of every
    /// agent — members and linked agents. One agent failing to stop
    /// (e.g. a wedged toolset) must not leave later agents' toolsets
    /// running, so keep stopping and aggregate; all failures are joined.
    pub async fn stop_tool_sets(&self, ctx: &Context) -> Result<()> {
        let mut errs = Vec::new();
        for a in self.agents.iter().chain(self.linked_agents.iter()) {
            if let Err(e) = a.stop_tool_sets(ctx).await {
                errs.push(Error::Other(anyhow::anyhow!(
                    "failed to stop tool sets of agent {}: {e}",
                    a.name()
                )));
            }
        }
        match join(errs) {
            Some(joined) => Err(Error::Other(anyhow::anyhow!(joined))),
            None => Ok(()),
        }
    }

    /// Go `WithPermissions` (team.go:45): installs the team permission
    /// checker. Deviation: Go shares the caller's `*Checker`; Rust stores a
    /// copy (`Checker` is cheap: three `Vec<String>`).
    /// Go `WithAgents`: replaces the team's agents.
    pub fn with_agents(mut self, agents: Vec<Arc<Agent>>) -> Self {
        self.agents = agents;
        self
    }

    pub fn with_permissions(mut self, checker: Checker) -> Self {
        self.permissions = Some(checker);
        self
    }

    /// Go `Permissions` (team.go:187): nil when no permissions are configured.
    pub fn permissions(&self) -> Option<&Checker> {
        self.permissions.as_ref()
    }

    /// Go `SetPermissions` (team.go:201): replaces the checker after
    /// construction (merging user-level global permission sources). `None`
    /// clears, matching Go's nil-pointer assignment.
    pub fn set_permissions(&mut self, checker: Option<Checker>) {
        self.permissions = checker;
    }

    /// Go `WithAgentConfigs` (team.go:54): retains the per-agent resolved
    /// configs (keyed by name) for inspection surfaces; Go stores the map
    /// directly with no defensive clone.
    pub fn with_agent_configs(mut self, configs: HashMap<String, AgentConfig>) -> Self {
        self.agent_configs = configs;
        self
    }

    /// Go `AgentConfig` (team.go:180): the retained config for `name`. Go
    /// returns `(zero, false)` when none was retained — Rust `None`.
    pub fn agent_config(&self, name: &str) -> Option<&AgentConfig> {
        self.agent_configs.get(name)
    }

    /// Go `WithRuntimeSafety` (team.go:62): records the config-wide
    /// `runtime.safety` default the team was loaded with.
    pub fn with_runtime_safety(mut self, mode: SafetyMode) -> Self {
        self.runtime_safety = mode;
        self
    }

    /// Go `WithEvaluators` (team.go:205): clones the map defensively; a nil
    /// (absent) map stays absent, matching Go's nil-map semantics.
    pub fn with_evaluators(
        mut self,
        evaluators: Option<HashMap<String, Arc<dyn Evaluator>>>,
    ) -> Self {
        self.evaluators = evaluators.unwrap_or_default();
        self
    }

    /// Go `Team.Evaluator` (team.go:211): the team-scoped client for `name`.
    pub fn evaluator(&self, name: &str) -> Option<Arc<dyn Evaluator>> {
        self.evaluators.get(name).cloned()
    }

    /// Go `RuntimeSafety` (team.go:194): empty when the config declares
    /// none. A default only — user choices and per-agent safety win.
    pub fn runtime_safety(&self) -> &SafetyMode {
        &self.runtime_safety
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::FakeProvider;

    #[test]
    fn default_agent_prefers_root_then_first() {
        assert!(Team::default().default_agent().is_err());
        let t = Team::new(vec![Agent::new("a", ""), Agent::new("root", "")]);
        assert_eq!(t.default_agent().unwrap().name(), "root");
        let t = Team::new(vec![Agent::new("a", ""), Agent::new("b", "")]);
        assert_eq!(t.default_agent().unwrap().name(), "a");
    }

    #[test]
    fn agent_or_default_and_not_found_message() {
        let t = Team::new(vec![Agent::new("a", ""), Agent::new("b", "")]);
        assert_eq!(t.agent_or_default("").unwrap().name(), "a");
        assert_eq!(t.agent_or_default("b").unwrap().name(), "b");
        let err = t.agent("zzz").unwrap_err().to_string();
        assert!(
            err.contains("agent not found: zzz (available agents: a, b)"),
            "{err}"
        );
        assert!(Team::default()
            .agent("x")
            .unwrap_err()
            .to_string()
            .contains("no agents loaded"));
    }

    #[test]
    fn agents_info_reports_model() {
        let a = Agent::builder("root", "")
            .with_description("d")
            .with_model(FakeProvider::new("openai/gpt"))
            .build();
        let t = Team::new(vec![a, Agent::new("bare", "")]);
        let info = t.agents_info();
        assert_eq!(
            info[0],
            AgentInfo {
                name: "root".into(),
                description: "d".into(),
                provider: "openai".into(),
                model: "gpt".into()
            }
        );
        assert_eq!(info[1].model, "");
        assert_eq!(t.size(), 2);
    }

    #[test]
    fn runtime_safety_defaults_empty_and_roundtrips() {
        // Go team_test.go TestRuntimeSafety (1:1).
        assert!(Team::default().runtime_safety().is_empty());
        let t = Team::new(vec![]).with_runtime_safety(SafetyMode::new(SafetyMode::BALANCED));
        assert_eq!(t.runtime_safety().as_str(), SafetyMode::BALANCED);
    }

    #[test]
    fn agent_config_retained_by_name() {
        // Go team_test.go TestAgentConfig (3 subtests).
        let configs = HashMap::from([(
            "root".to_string(),
            AgentConfig {
                name: "root".into(),
                model: "openai/gpt-5".into(),
                max_iterations: 42,
                ..Default::default()
            },
        )]);
        let t = Team::new(vec![Agent::new("root", "")]).with_agent_configs(configs);

        // "returns retained config by name".
        let cfg = t.agent_config("root").unwrap();
        assert_eq!(cfg.model, "openai/gpt-5");
        assert_eq!(cfg.max_iterations, 42);

        // "unknown agent returns false".
        assert!(t.agent_config("missing").is_none());

        // "team built without configs returns false".
        let bare = Team::new(vec![Agent::new("root", "")]);
        assert!(bare.agent_config("root").is_none());
    }

    #[test]
    fn permissions_default_none_set_and_clear() {
        // Edge extra: Go Permissions() hands out a nil pointer when unset;
        // SetPermissions replaces, and nil clears (user-global merge path).
        let t = Team::default();
        assert!(t.permissions().is_none());
        let t = t.with_permissions(Checker::from_rules(vec!["shell_*".into()], vec![], vec![]));
        assert_eq!(
            t.permissions().unwrap().allow_patterns(),
            &["shell_*".to_string()]
        );
        let mut t = t;
        t.set_permissions(None);
        assert!(t.permissions().is_none());
    }

    use std::any::{Any, TypeId};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use ruagent_core::tools::{Tool, ToolSet};
    use ruagent_tools::capabilities::Startable;

    /// Go `stopRecordingToolSet` (team_test.go:21): a Startable toolset whose
    /// Stop records calls and returns `stop_err`. Shared with the
    /// `team::workspace` tests via `pub(crate)`.
    pub(crate) struct StopRecording {
        pub(crate) stop_err: Option<String>,
        pub(crate) stops: AtomicUsize,
    }

    #[async_trait]
    impl ToolSet for StopRecording {
        async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
            Ok(Vec::new())
        }
        fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
            ruagent_tools::provide_caps!(self, cap, dyn Startable)
        }
    }

    #[async_trait]
    impl Startable for StopRecording {
        async fn start(&self, _ctx: &Context) -> Result<()> {
            Ok(())
        }
        async fn stop(&self, _ctx: &Context) -> Result<()> {
            self.stops.fetch_add(1, Ordering::SeqCst);
            match &self.stop_err {
                Some(m) => Err(Error::Other(anyhow::anyhow!(m.clone()))),
                None => Ok(()),
            }
        }
    }

    /// Go `TestStopToolSetsContinuesAcrossAgents` (team_test.go:39): an agent
    /// whose toolsets fail to stop must not abandon stopping the later
    /// agents' toolsets, and every failure surfaces in the joined error
    /// together with the owning agent's name. Go's `ErrorIs` on the two
    /// causes flattens into the joined message here.
    #[tokio::test]
    async fn stop_tool_sets_continues_across_agents() {
        use ruagent_tools::startable::{StartableOpts, StartableToolSet};

        let ctx = Context::background();
        let mk = |stop_err: Option<&'static str>| {
            Arc::new(StopRecording {
                stop_err: stop_err.map(String::from),
                stops: AtomicUsize::new(0),
            })
        };
        let ts_first = mk(Some("first boom"));
        let ts_second = mk(Some("second boom"));
        let ts_healthy = mk(None);

        // Go's WithToolSets wraps every toolset in NewStartable; the Rust
        // plain storage does not (Agent::stop_tool_sets only stops toolsets
        // with a Startable owner), so the fixture installs the owners itself.
        let own = |ts: Arc<StopRecording>| {
            StartableToolSet::new(ts as Arc<dyn ToolSet>, StartableOpts::default())
        };
        let owners: Vec<_> = [
            own(ts_first.clone()),
            own(ts_second.clone()),
            own(ts_healthy.clone()),
        ]
        .into_iter()
        .map(|o| o.clone() as Arc<dyn ToolSet>)
        .collect();
        let names = ["first", "second", "third"];
        let agents: Vec<Arc<Agent>> = names
            .iter()
            .zip(owners)
            .map(|(name, ts)| Agent::builder(*name, "").with_tool_sets([ts]).build())
            .collect();
        let tm = Team::new(agents);

        // Start every toolset so StopToolSets has something to stop.
        for name in names {
            let a = tm.agent(name).unwrap();
            for ts in a.disposable_tool_sets() {
                let owner = ruagent_core::tools::as_cap::<StartableToolSet>(&ts)
                    .expect("fixture toolset is startable");
                owner.start(&ctx).await.unwrap();
            }
        }

        let err = tm.stop_tool_sets(&ctx).await.unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("first boom"), "{msg}");
        assert!(msg.contains("second boom"), "{msg}");
        assert!(msg.contains("agent first"), "{msg}");
        assert!(msg.contains("agent second"), "{msg}");
        assert_eq!(ts_first.stops.load(Ordering::SeqCst), 1);
        assert_eq!(
            ts_second.stops.load(Ordering::SeqCst),
            1,
            "an earlier failing agent must not abandon the next agent's toolsets"
        );
        assert_eq!(
            ts_healthy.stops.load(Ordering::SeqCst),
            1,
            "a failing earlier agent must not abandon stopping later agents' toolsets"
        );
    }
}
