//! Port of `pkg/config/latest/routing.go` (behaviour; structs in types.rs).

use std::collections::{BTreeMap, BTreeSet};

use super::types::{AgentConfig, Config, HookDefinition, HooksConfig, RoutingPolicy};

pub const EVENT_BEFORE_AGENT_RUN: &str = "before_agent_run";
pub const EVENT_AFTER_AGENT_COMPLETE: &str = "after_agent_complete";

const CONTROL_EVENTS: [&str; 2] = [EVENT_BEFORE_AGENT_RUN, EVENT_AFTER_AGENT_COMPLETE];

impl RoutingPolicy {
    pub fn validate(this: Option<&Self>) -> Result<(), String> {
        let Some(p) = this else {
            return Err("routing_policy is required".into());
        };
        if p.routes.is_empty() {
            return Err("routing_policy.routes must not be empty".into());
        }
        if !p.min_probability.is_finite() || p.min_probability <= 0.0 || p.min_probability > 1.0 {
            return Err(
                "routing_policy.min_probability must be greater than 0 and at most 1".into(),
            );
        }
        if p.routes
            .iter()
            .any(|(c, a)| c.trim().is_empty() || a.trim().is_empty())
        {
            return Err("routing_policy.routes must not contain empty choices or agents".into());
        }
        Ok(())
    }
}

impl HooksConfig {
    /// Distinct hooks on a control event (duplicates from merging collapse).
    fn control_hooks(this: Option<&Self>, event: &str) -> Vec<HookDefinition> {
        let Some(h) = this else { return Vec::new() };
        let configured = match event {
            EVENT_BEFORE_AGENT_RUN => &h.before_agent_run,
            EVENT_AFTER_AGENT_COMPLETE => &h.after_agent_complete,
            _ => return Vec::new(),
        };
        let mut distinct: Vec<HookDefinition> = Vec::new();
        for hook in configured.iter() {
            if !distinct.contains(hook) {
                distinct.push(hook.clone());
            }
        }
        distinct
    }

    pub fn has_control_hooks(this: Option<&Self>) -> bool {
        this.is_some_and(|h| !h.before_agent_run.is_empty() || !h.after_agent_complete.is_empty())
    }
}

impl Config {
    pub(crate) fn validate_routing(&self) -> Result<(), String> {
        let by_name: BTreeMap<&str, &AgentConfig> =
            self.agents.iter().map(|a| (a.name.as_str(), a)).collect();
        let routed = self
            .agents
            .iter()
            .any(|a| a.routing.is_some() || HooksConfig::has_control_hooks(a.hooks.as_ref()));
        if !routed {
            return Ok(()); // force_handoff cycles are validated with their own diagnostics
        }
        let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for a in self.agents.iter() {
            let targets = self
                .validate_agent_routing(a, &by_name)
                .map_err(|e| format!("agents.{}: {e}", a.name))?;
            edges.insert(a.name.clone(), targets);
        }
        reject_routing_cycles(&self.agents, &edges)
    }

    fn validate_agent_routing(
        &self,
        a: &AgentConfig,
        by_name: &BTreeMap<&str, &AgentConfig>,
    ) -> Result<Vec<String>, String> {
        let mut edges = Vec::new();
        if !a.force_handoff.is_empty()
            && a.force_handoff != a.name
            && by_name.contains_key(a.force_handoff.as_str())
        {
            edges.push(a.force_handoff.clone());
        }

        let mut selectors = Vec::new();
        for event in CONTROL_EVENTS {
            let hooks = HooksConfig::control_hooks(a.hooks.as_ref(), event);
            if hooks.len() > 1 {
                return Err(format!(
                    "hooks.{event}: at most one selector is allowed after merging, found {} distinct definitions",
                    hooks.len()
                ));
            }
            selectors.extend(hooks);
        }
        if selectors.is_empty() {
            if a.routing.is_some() {
                return Err(
                    "routing requires a before_agent_run or after_agent_complete hook".into(),
                );
            }
            return Ok(edges);
        }
        let Some(routing) = &a.routing else {
            return Err(
                "before_agent_run and after_agent_complete hooks require routing.allowed_agents"
                    .into(),
            );
        };
        if a.harness.is_some() {
            return Err("routing hooks are not supported on harness agents".into());
        }
        if a.hooks
            .as_ref()
            .is_some_and(|h| !h.after_agent_complete.is_empty())
            && !a.force_handoff.is_empty()
        {
            return Err("hooks.after_agent_complete cannot be combined with force_handoff".into());
        }

        if routing.allowed_agents.is_empty() {
            return Err("routing.allowed_agents must not be empty".into());
        }
        let mut seen = BTreeSet::new();
        for name in &routing.allowed_agents {
            if seen.contains(name) {
                return Err(format!(
                    "routing.allowed_agents lists {name:?} more than once"
                ));
            }
            if *name == a.name {
                return Err(format!(
                    "routing.allowed_agents must not include the agent itself ({name:?})"
                ));
            }
            seen.insert(name.clone());
            let Some(target) = by_name.get(name.as_str()) else {
                return Err(format!(
                    "routing.allowed_agents references unknown local agent {name:?}"
                ));
            };
            if target.harness.is_some() {
                return Err(format!(
                    "routing.allowed_agents: harness agent {name:?} cannot be a route target"
                ));
            }
        }
        let def = &routing.default_agent;
        if !def.is_empty() && !seen.contains(def) {
            return Err(format!(
                "routing.default_agent {def:?} must be in routing.allowed_agents"
            ));
        }

        for hook in &selectors {
            edges.extend(self.validate_selector(a, hook, &seen)?);
        }
        Ok(edges)
    }

    fn validate_selector(
        &self,
        a: &AgentConfig,
        hook: &HookDefinition,
        allowed: &BTreeSet<String>,
    ) -> Result<Vec<String>, String> {
        if hook.r#type == "model" {
            return Err(
                "model hooks cannot select routes; use a command or choice evaluator".into(),
            );
        }
        if hook.r#type != "evaluator" {
            if hook.routing_policy.is_some() {
                return Err("routing_policy requires type evaluator".into());
            }
            return Ok(allowed.iter().cloned().collect());
        }
        if hook.evaluator_policy.is_some() {
            return Err(
                "evaluator hooks on before_agent_run and after_agent_complete use routing_policy, not evaluator_policy".into(),
            );
        }
        let routing = a.routing.as_ref().expect("checked by caller");
        if routing.default_agent.is_empty() {
            return Err(
                "routing.default_agent is required when an evaluator selects the route".into(),
            );
        }
        let Some(def) = self.evaluators.get(&hook.evaluator) else {
            return Err(format!("unknown evaluator {:?}", hook.evaluator));
        };
        if def.r#type != "choice" {
            return Err(format!(
                "evaluator {:?}: routing requires a choice evaluator, got {:?}",
                hook.evaluator, def.r#type
            ));
        }
        RoutingPolicy::validate(hook.routing_policy.as_ref())?;
        let policy = hook.routing_policy.as_ref().unwrap();
        if let Some(choice) = policy.routes.keys().find(|c| !def.choices.contains_key(*c)) {
            return Err(format!(
                "routing_policy.routes: unknown evaluator choice {choice:?}"
            ));
        }
        if let Some(choice) = def.choices.keys().find(|c| !policy.routes.contains_key(*c)) {
            return Err(format!(
                "routing_policy.routes: missing route for evaluator choice {choice:?}"
            ));
        }
        let mut targets = BTreeSet::from([routing.default_agent.clone()]);
        for (choice, agent) in &policy.routes {
            if *agent == a.name {
                return Err(format!(
                    "routing_policy.routes: choice {choice:?} routes to the agent itself"
                ));
            }
            if !allowed.contains(agent) {
                return Err(format!(
                    "routing_policy.routes: choice {choice:?} routes to {agent:?}, which is not in routing.allowed_agents"
                ));
            }
            targets.insert(agent.clone());
        }
        Ok(targets.into_iter().collect())
    }
}

fn reject_routing_cycles(
    agents: &[AgentConfig],
    edges: &BTreeMap<String, Vec<String>>,
) -> Result<(), String> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Visiting,
        Done,
    }
    fn visit<'a>(
        name: &'a str,
        edges: &'a BTreeMap<String, Vec<String>>,
        state: &mut BTreeMap<&'a str, State>,
    ) -> Result<(), String> {
        match state.get(name) {
            Some(State::Visiting) => {
                return Err(format!("routing cycle detected involving agent {name:?}"))
            }
            Some(State::Done) => return Ok(()),
            None => {}
        }
        state.insert(name, State::Visiting);
        for next in edges.get(name).into_iter().flatten() {
            visit(next, edges, state)?;
        }
        state.insert(name, State::Done);
        Ok(())
    }
    let mut state = BTreeMap::new();
    for a in agents {
        visit(&a.name, edges, &mut state)?;
    }
    Ok(())
}
