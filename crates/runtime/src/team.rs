//! Port of docker-agent `pkg/team/team.go` (evaluators deferred —
//! `pkg/evaluator` not ported; `Dispose` lives in `team/workspace.rs`).

mod workspace;

use std::collections::HashMap;
use std::sync::Arc;

use ruagent_config::latest::{AgentConfig, SafetyMode};
use ruagent_core::{Context, Error, Result};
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

#[derive(Debug, Default, Clone)]
pub struct Team {
    agents: Vec<Arc<Agent>>,
    /// Go `permissions *permissions.Checker` (team.go:21): nil when unset.
    permissions: Option<Checker>,
    /// Go `agentConfigs map[string]latest.AgentConfig` (team.go:34): nil map
    /// means "not retained"; an empty Rust map answers `None` identically.
    agent_configs: HashMap<String, AgentConfig>,
    /// Go `runtimeSafety latest.SafetyMode` (team.go:28): empty when the
    /// config declares none.
    runtime_safety: SafetyMode,
}

impl Team {
    pub fn new(agents: Vec<Arc<Agent>>) -> Self {
        Self {
            agents,
            permissions: None,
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

    /// Go `Team.StopToolSets` (team.go:163): stop every agent's toolsets;
    /// one agent failing to stop (e.g. a wedged toolset) must not leave
    /// later agents' toolsets running, so keep stopping and aggregate.
    ///
    /// Deviation: Go also stops `linkedAgents`; ruagent's Team has no
    /// linked-agent concept (staged port), so only `agents` are walked.
    pub async fn stop_tool_sets(&self, ctx: &Context) -> Result<()> {
        let mut errs: Vec<Error> = Vec::new();
        for agent in &self.agents {
            if let Err(e) = agent.stop_tool_sets(ctx).await {
                errs.push(
                    anyhow::anyhow!("failed to stop tool sets of agent {}: {e}", agent.name())
                        .into(),
                );
            }
        }
        ruagent_tools::errors::join(errs)
            .map(|joined| Error::Other(anyhow::Error::new(joined)))
            .map_or(Ok(()), Err)
    }

    /// Go `WithPermissions` (team.go:45): installs the team permission
    /// checker. Deviation: Go shares the caller's `*Checker`; Rust stores a
    /// copy (`Checker` is cheap: three `Vec<String>`).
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
}
