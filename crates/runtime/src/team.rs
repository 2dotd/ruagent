//! Port of docker-agent `pkg/team/team.go` (permissions/evaluators/configs deferred).

use std::sync::Arc;

use ruagent_core::{Error, Result};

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
}

impl Team {
    pub fn new(agents: Vec<Arc<Agent>>) -> Self {
        Self { agents }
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
}
