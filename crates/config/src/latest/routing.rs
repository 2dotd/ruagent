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

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::types::{AgentRouting, HarnessConfig, HookMatcherConfig};
    use crate::latest::parse;

    /// Go `routingSource` in pkg/config/latest/routing_test.go.
    const ROUTING_SOURCE: &str = "\
evaluators:
  task_route:
    provider: typesafe
    model: jev-latest
    type: choice
    instructions: Classify the work required by the request in input.
    choices:
      simple: Direct explanations.
      complex: Hard debugging.
      unclear: Missing information.
agents:
  root:
    model: openai/gpt-5-mini
    routing:
      allowed_agents: [quick, specialist, clarifier]
      default_agent: clarifier
    hooks:
      before_agent_run:
        - type: evaluator
          evaluator: task_route
          routing_policy:
            routes: {simple: quick, complex: specialist, unclear: clarifier}
            min_probability: 0.85
  quick:
    model: openai/gpt-5-mini
  specialist:
    model: openai/gpt-5
    force_handoff: reviewer
  reviewer:
    model: openai/gpt-5
  clarifier:
    model: openai/gpt-5-mini
";

    /// Port of Go TestRoutingConfigRoundTrip.
    #[test]
    fn routing_config_round_trip() {
        let cfg = parse(ROUTING_SOURCE.as_bytes()).expect("parse");
        let root = cfg.agents.iter().next().expect("root agent");
        assert_eq!(
            root.routing,
            Some(AgentRouting {
                allowed_agents: vec!["quick".into(), "specialist".into(), "clarifier".into()],
                default_agent: "clarifier".into(),
            })
        );
        let policy = root
            .hooks
            .as_ref()
            .expect("hooks")
            .before_agent_run
            .iter()
            .next()
            .expect("hook")
            .routing_policy
            .as_ref()
            .expect("routing_policy");
        assert_eq!(
            policy.routes.get("simple").map(String::as_str),
            Some("quick")
        );
        assert_eq!(
            policy.routes.get("complex").map(String::as_str),
            Some("specialist")
        );
        assert_eq!(
            policy.routes.get("unclear").map(String::as_str),
            Some("clarifier")
        );
        assert!((policy.min_probability - 0.85).abs() < 1e-9, "{}", policy.min_probability);
        assert!(!HooksConfig::is_empty(root.hooks.as_ref()));
        assert!(HooksConfig::has_control_hooks(root.hooks.as_ref()));

        let data = serde_json::to_string(&cfg).expect("json marshal");
        let decoded: Config = serde_json::from_str(&data).expect("json parse");
        decoded.validate().expect("validate decoded");
        assert_eq!(
            decoded.agents.iter().next().expect("root").routing,
            root.routing
        );
        assert_eq!(decoded.agents.iter().next().expect("root").hooks, root.hooks);
    }

    /// Port of Go TestRoutingConfigValidation (all 16 rows). Go surfaces
    /// these errors from `yaml.Unmarshal`; the Rust port surfaces the same
    /// errors from `latest::parse` (decode + validate), same messages.
    #[test]
    fn routing_config_validation() {
        let cases: &[(&str, &str, &str, &str)] = &[
            ("valid baseline", "", "", ""),
            (
                "unknown field",
                "min_probability: 0.85",
                "min_probability: 0.85\n            sneaky: true",
                "hook event must be",
            ),
            ("unknown evaluator", "evaluator: task_route", "evaluator: missing", "unknown evaluator"),
            (
                "missing route",
                "unclear: clarifier}",
                "}",
                "missing route for evaluator choice",
            ),
            (
                "extra route",
                "unclear: clarifier}",
                "unclear: clarifier, bogus: quick}",
                "unknown evaluator choice",
            ),
            (
                "destination not allowed",
                "complex: specialist",
                "complex: reviewer",
                "not in routing.allowed_agents",
            ),
            (
                "unknown allowed agent",
                "allowed_agents: [quick,",
                "allowed_agents: [ghost, quick,",
                "unknown local agent",
            ),
            (
                "self route",
                "allowed_agents: [quick,",
                "allowed_agents: [root, quick,",
                "must not include the agent itself",
            ),
            (
                "duplicate allowed",
                "allowed_agents: [quick,",
                "allowed_agents: [quick, quick,",
                "more than once",
            ),
            (
                "default outside allowlist",
                "default_agent: clarifier",
                "default_agent: reviewer",
                "must be in routing.allowed_agents",
            ),
            (
                "missing default",
                "      default_agent: clarifier\n",
                "",
                "routing.default_agent is required",
            ),
            (
                "empty allowlist",
                "allowed_agents: [quick, specialist, clarifier]",
                "allowed_agents: []",
                "must not be empty",
            ),
            ("threshold zero", "min_probability: 0.85", "min_probability: 0", "min_probability"),
            (
                "threshold above one",
                "min_probability: 0.85",
                "min_probability: 1.5",
                "min_probability",
            ),
            (
                "evaluator policy on control event",
                "routing_policy:\n            routes: {simple: quick, complex: specialist, unclear: clarifier}\n            min_probability: 0.85",
                "evaluator_policy:\n            decisions: {simple: allow}\n            min_probability: 0.85\n            fallback: ask",
                "routing_policy, not evaluator_policy",
            ),
            (
                "model hook",
                "type: evaluator\n          evaluator: task_route\n          routing_policy:\n            routes: {simple: quick, complex: specialist, unclear: clarifier}\n            min_probability: 0.85",
                "type: model\n          model: openai/gpt-5-mini\n          prompt: route it",
                "model hooks cannot select routes",
            ),
            (
                "non-choice evaluator",
                "type: choice\n    instructions: Classify the work required by the request in input.\n    choices:\n      simple: Direct explanations.\n      complex: Hard debugging.\n      unclear: Missing information.",
                "type: boolean\n    instructions: Is it hard?",
                "requires a choice evaluator",
            ),
        ];
        for (name, old, replacement, want) in cases {
            let mut src = ROUTING_SOURCE.to_string();
            if !old.is_empty() {
                assert!(src.contains(*old), "case {name}: source lacks {old:?}");
                src = src.replacen(old, replacement, 1);
            }
            let res = parse(src.as_bytes());
            if want.is_empty() {
                res.unwrap_or_else(|e| panic!("case {name}: unexpected error: {e}"));
            } else {
                let err = res.expect_err(&format!("case {name}: expected error")).to_string();
                assert!(err.contains(*want), "case {name}: {err:?} lacks {want:?}");
            }
        }
    }

    /// Port of Go TestRoutingCompositionValidation (all 12 subtests).
    #[test]
    fn routing_composition_validation() {
        let parse_source = || parse(ROUTING_SOURCE.as_bytes()).expect("parse baseline");
        let command = || HookDefinition {
            r#type: "command".into(),
            command: "./select.sh".into(),
            ..Default::default()
        };

        // one distinct selector per event
        let mut cfg = parse_source();
        let root = cfg.agents.iter_mut().next().expect("root");
        let hooks = root.hooks.as_mut().expect("hooks");
        // HookDefinitions derefs to Vec<HookDefinition>; append via the vec.
        let list: &mut Vec<HookDefinition> = &mut hooks.before_agent_run.0;
        list.push(command());
        let err = cfg.validate().expect_err("expected error").to_string();
        assert!(err.contains("at most one selector"), "{err:?}");

        // identical selectors deduplicate
        let mut cfg = parse_source();
        let root = cfg.agents.iter_mut().next().expect("root");
        let hooks = root.hooks.as_mut().expect("hooks");
        let first = hooks.before_agent_run.iter().next().expect("hook").clone();
        let list: &mut Vec<HookDefinition> = &mut hooks.before_agent_run.0;
        list.push(first);
        cfg.validate().expect("duplicates deduplicate");

        // hooks require routing
        let mut cfg = parse_source();
        cfg.agents.iter_mut().next().expect("root").routing = None;
        let err = cfg.validate().expect_err("expected error").to_string();
        assert!(err.contains("require routing.allowed_agents"), "{err:?}");

        // routing requires hooks
        let mut cfg = parse_source();
        cfg.agents.iter_mut().next().expect("root").hooks = None;
        let err = cfg.validate().expect_err("expected error").to_string();
        assert!(
            err.contains("routing requires a before_agent_run or after_agent_complete hook"),
            "{err:?}"
        );

        // completion hook conflicts with force_handoff (specialist)
        let mut cfg = parse_source();
        let specialist = cfg.agents.get_mut(2).expect("specialist");
        specialist.routing = Some(AgentRouting {
            allowed_agents: vec!["reviewer".into()],
            ..Default::default()
        });
        specialist.hooks = Some(HooksConfig {
            after_agent_complete: vec![command()].into(),
            ..Default::default()
        });
        let err = cfg.validate().expect_err("expected error").to_string();
        assert!(err.contains("cannot be combined with force_handoff"), "{err:?}");

        // command selector may route to any allowed agent
        let mut cfg = parse_source();
        let root = cfg.agents.iter_mut().next().expect("root");
        root.hooks = Some(HooksConfig {
            before_agent_run: vec![command()].into(),
            ..Default::default()
        });
        root.routing = Some(AgentRouting {
            allowed_agents: vec!["quick".into()],
            ..Default::default()
        });
        cfg.validate().expect("command selector routes to allowed agents");

        // harness agents cannot be route targets (quick)
        let mut cfg = parse_source();
        cfg.agents.get_mut(1).expect("quick").harness = Some(HarnessConfig::default());
        let err = cfg.validate().expect_err("expected error").to_string();
        assert!(err.contains("harness agent"), "{err:?}");

        // hook cycles are rejected (quick -> root via completion hook)
        let mut cfg = parse_source();
        let quick = cfg.agents.get_mut(1).expect("quick");
        quick.routing = Some(AgentRouting {
            allowed_agents: vec!["root".into()],
            ..Default::default()
        });
        quick.force_handoff = String::new();
        quick.hooks = Some(HooksConfig {
            after_agent_complete: vec![command()].into(),
            ..Default::default()
        });
        let err = cfg.validate().expect_err("expected error").to_string();
        assert!(err.contains("routing cycle"), "{err:?}");

        // cycles through forced handoffs are rejected (reviewer -> root)
        let mut cfg = parse_source();
        cfg.agents.get_mut(3).expect("reviewer").force_handoff = "root".into();
        let err = cfg.validate().expect_err("expected error").to_string();
        assert!(err.contains("routing cycle"), "{err:?}");

        // routing policy is rejected on tool_guard
        let hooks = HooksConfig {
            tool_guard: vec![HookMatcherConfig {
                hooks: vec![HookDefinition {
                    r#type: "evaluator".into(),
                    evaluator: "task_route".into(),
                    routing_policy: Some(RoutingPolicy {
                        routes: BTreeMap::from([("a".to_string(), "b".to_string())]),
                        min_probability: 0.5,
                    }),
                    ..Default::default()
                }]
                .into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        };
        let err = hooks.validate().expect_err("expected error").to_string();
        assert!(err.contains("use evaluator_policy, not routing_policy"), "{err:?}");

        // model hooks are rejected on control events
        let hooks = HooksConfig {
            after_agent_complete: vec![HookDefinition {
                r#type: "model".into(),
                model: "openai/gpt-5-mini".into(),
                prompt: "route".into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        };
        let err = hooks.validate().expect_err("expected error").to_string();
        assert!(err.contains("model hooks cannot select routes"), "{err:?}");

        // routing policy requires an evaluator hook
        let hooks = HooksConfig {
            before_agent_run: vec![HookDefinition {
                r#type: "command".into(),
                command: "x".into(),
                routing_policy: Some(RoutingPolicy::default()),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        };
        let err = hooks.validate().expect_err("expected error").to_string();
        assert!(err.contains("evaluator fields require type evaluator"), "{err:?}");

        // plain configs are untouched
        parse(
            b"agents:\n  root:\n    model: openai/gpt-5-mini\n    force_handoff: root\n",
        )
        .expect("plain config");
    }
}
