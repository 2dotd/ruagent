//! Port of `pkg/config/requirements.go`: which providers, toolset types and
//! optional features a config needs, so embedders that link only a subset
//! can reject it up front with every location listed.

use std::collections::BTreeMap;
use std::fmt;

use ruagent_config::latest::{self, HooksConfig};
use ruagent_model::provider::defaults::resolve_type;

use super::effective::effective_compaction_model_ref;
use super::references::is_external_reference;

/// Go `Feature`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Feature {
    CodeMode,
    DeferredTools,
    ExternalAgents,
    Harness,
    AgentRouting,
    Hooks,
    Evaluators,
    Skills,
    Toon,
}

impl Feature {
    pub fn as_str(self) -> &'static str {
        match self {
            Feature::CodeMode => "code_mode",
            Feature::DeferredTools => "deferred_tools",
            Feature::ExternalAgents => "external_agents",
            Feature::Harness => "harness",
            Feature::AgentRouting => "agent_routing",
            Feature::Hooks => "hooks",
            Feature::Evaluators => "evaluators",
            Feature::Skills => "skills",
            Feature::Toon => "toon",
        }
    }
}

/// Go `Requirements`: name → config locations that need it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Requirements {
    pub providers: BTreeMap<String, Vec<String>>,
    pub toolsets: BTreeMap<String, Vec<String>>,
    pub features: BTreeMap<Feature, Vec<String>>,
}

/// Go `Requires`. First-available selectors are skipped: they resolve
/// against the environment at load time.
pub fn requires(cfg: &latest::Config) -> Requirements {
    let mut r = Requirements::default();
    for name in cfg.evaluators.keys() {
        r.feature(Feature::Evaluators, format!("evaluators.{name}"));
    }
    for (name, m) in &cfg.models {
        r.model(cfg, m, &format!("models.{name}"));
    }
    for (name, ts) in &cfg.toolsets {
        r.toolset(cfg, ts, &format!("toolsets.{name}"));
    }
    for a in cfg.agents.iter() {
        let loc = format!("agents.{}", a.name);
        for (i, rf) in a.get_fallback_models().iter().enumerate() {
            r.model_ref(cfg, rf, &format!("{loc}.fallback.models[{i}]"));
        }
        let cm = effective_compaction_model_ref(cfg, a);
        if !cm.is_empty() {
            r.model_ref(cfg, &cm, &format!("{loc}.compaction_model"));
        }
        for (i, ts) in a.toolsets.iter().enumerate() {
            r.toolset(cfg, ts, &format!("{loc}.toolsets[{i}]"));
        }
        for (i, s) in a.skills.inline.iter().enumerate() {
            if !s.model.is_empty() {
                r.model_ref(cfg, &s.model, &format!("{loc}.skills.inline[{i}].model"));
            }
        }
        if a.code_mode_tools {
            r.feature(Feature::CodeMode, format!("{loc}.code_mode_tools"));
        }
        if a.harness.is_some() {
            r.feature(Feature::Harness, format!("{loc}.harness"));
        }
        if !HooksConfig::is_empty(a.hooks.as_ref()) {
            r.feature(Feature::Hooks, format!("{loc}.hooks"));
        }
        if a.routing.is_some() || HooksConfig::has_control_hooks(a.hooks.as_ref()) {
            r.feature(Feature::AgentRouting, format!("{loc}.routing"));
        }
        if a.skills.enabled() {
            r.feature(Feature::Skills, format!("{loc}.skills"));
        }
        r.agent_refs(&a.sub_agents, &format!("{loc}.sub_agents"));
        r.agent_refs(&a.handoffs, &format!("{loc}.handoffs"));
        if !a.force_handoff.is_empty() {
            r.agent_refs(std::slice::from_ref(&a.force_handoff), &format!("{loc}.force_handoff"));
        }
    }
    r
}

impl Requirements {
    fn model(&mut self, cfg: &latest::Config, m: &latest::ModelConfig, loc: &str) {
        if m.is_first_available() {
            return;
        }
        self.provider(cfg, m, loc);
        for (i, rule) in m.routing.iter().enumerate() {
            self.model_ref(cfg, &rule.model, &format!("{loc}.routing[{i}].model"));
        }
        if !m.title_model.is_empty() {
            self.model_ref(cfg, &m.title_model, &format!("{loc}.title_model"));
        }
        if !m.compaction_model.is_empty() {
            self.model_ref(cfg, &m.compaction_model, &format!("{loc}.compaction_model"));
        }
    }

    fn model_ref(&mut self, cfg: &latest::Config, r: &str, loc: &str) {
        if cfg.models.contains_key(r) {
            return;
        }
        if let Ok(inline) = latest::parse_model_ref(r) {
            self.provider(cfg, &inline, loc);
        }
    }

    fn provider(&mut self, cfg: &latest::Config, m: &latest::ModelConfig, loc: &str) {
        if m.provider.is_empty() {
            return;
        }
        let resolved = resolve_type(m, Some(&cfg.providers));
        let loc = if resolved != m.provider {
            format!("{loc} (provider {:?})", m.provider)
        } else {
            loc.to_string()
        };
        self.providers.entry(resolved).or_default().push(loc);
    }

    fn toolset(&mut self, cfg: &latest::Config, ts: &latest::Toolset, loc: &str) {
        if ts.r#type.is_empty() {
            return;
        }
        self.toolsets.entry(ts.r#type.clone()).or_default().push(loc.to_string());
        if !ts.model.is_empty() {
            self.model_ref(cfg, &ts.model, &format!("{loc}.model"));
        }
        if !ts.toon.is_empty() {
            self.feature(Feature::Toon, format!("{loc}.toon"));
        }
        if !ts.defer.is_empty() {
            self.feature(Feature::DeferredTools, format!("{loc}.defer"));
        }
    }

    fn feature(&mut self, f: Feature, loc: String) {
        self.features.entry(f).or_default().push(loc);
    }

    fn agent_refs(&mut self, refs: &[String], loc: &str) {
        for (i, r) in refs.iter().enumerate() {
            if is_external_reference(r) {
                self.feature(Feature::ExternalAgents, format!("{loc}[{i}]"));
            }
        }
    }

    /// Go `Check`: every unsupported item, or `None` when all are enabled.
    pub fn check(
        &self,
        has_provider: impl Fn(&str) -> bool,
        has_toolset: impl Fn(&str) -> bool,
        features: &[Feature],
    ) -> Result<(), UnsupportedError> {
        let pick = |m: &BTreeMap<String, Vec<String>>, ok: &dyn Fn(&str) -> bool| -> Vec<Unsupported> {
            m.iter()
                .filter(|(k, _)| !ok(k))
                .map(|(k, v)| Unsupported { name: k.clone(), locations: v.clone() })
                .collect()
        };
        let mut feats: Vec<(&Feature, &Vec<String>)> = self.features.iter().collect();
        // Go sorts features by their string name.
        feats.sort_by_key(|(f, _)| f.as_str());
        let u = UnsupportedError {
            providers: pick(&self.providers, &has_provider),
            toolsets: pick(&self.toolsets, &has_toolset),
            features: feats
                .into_iter()
                .filter(|(f, _)| !features.contains(f))
                .map(|(f, v)| Unsupported { name: f.as_str().into(), locations: v.clone() })
                .collect(),
        };
        if u.providers.is_empty() && u.toolsets.is_empty() && u.features.is_empty() {
            Ok(())
        } else {
            Err(u)
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Unsupported {
    pub name: String,
    pub locations: Vec<String>,
}

/// Go `UnsupportedError`.
#[derive(Debug, Clone, PartialEq)]
pub struct UnsupportedError {
    pub providers: Vec<Unsupported>,
    pub toolsets: Vec<Unsupported>,
    pub features: Vec<Unsupported>,
}

impl fmt::Display for UnsupportedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("config uses items this application does not enable:")?;
        for (kind, list) in [("provider", &self.providers), ("toolset type", &self.toolsets), ("feature", &self.features)] {
            for u in list {
                write!(f, "\n  {kind} {:?} at {}", u.name, u.locations.join(", "))?;
            }
        }
        Ok(())
    }
}

impl std::error::Error for UnsupportedError {}

#[cfg(test)]
mod tests {
    use ruagent_core::Context;

    use super::*;
    use crate::config::{load, new_bytes_source, LoadOptions};

    const YAML: &str = r#"
providers:
  corp:
    provider: anthropic
    base_url: https://llm.corp.example
models:
  main:
    provider: corp
    model: claude-sonnet-5-5
    title_model: openai/gpt-4o-mini
  cheap:
    provider: mistral
    model: mistral-small
  router:
    provider: anthropic
    model: claude-haiku-4-5
    routing:
      - model: google/gemini-2.5-flash
        examples: [write code]
toolsets:
  fs:
    type: filesystem
agents:
  root:
    model: main
    instruction: hi
    toolsets:
      - type: shell
        toon: ".*"
        model: google/gemini-2.5-pro
      - type: mcp
        command: foo
        defer: true
    use_toolsets: [fs]
    fallback:
      models: [cheap, amazon-bedrock/nova]
    compaction_model: dmr/ai/qwen3
    sub_agents: [helper, reviewer:myorg/reviewer:v1]
    hooks:
      pre_tool_use:
        - matcher: shell
          hooks:
            - type: command
              command: echo
    skills:
      - name: deploy
        description: deploy things
        context: fork
        model: amazon-bedrock/nova-lite
        instructions: go
  helper:
    model: cheap
    instruction: hi
    harness:
      type: codex
    code_mode_tools: true
"#;

    async fn cfg(yaml: &str) -> latest::Config {
        let src = new_bytes_source("agent.yaml", yaml.as_bytes().to_vec());
        load(&Context::background(), &*src, LoadOptions::new()).await.unwrap()
    }

    fn sv(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn sorted(mut v: Vec<String>) -> Vec<String> {
        v.sort();
        v
    }

    #[tokio::test]
    async fn test_requires() {
        let r = requires(&cfg(YAML).await);
        // Go's model map order is sorted here too; agent locations come after.
        let p = |k: &str| sorted(r.providers.get(k).cloned().unwrap_or_default());
        assert_eq!(p("anthropic"), sorted(sv(&[r#"models.main (provider "corp")"#, "models.router"])));
        assert_eq!(p("openai"), sorted(sv(&[r#"models.cheap (provider "mistral")"#, "models.main.title_model"])));
        assert_eq!(p("google"), sorted(sv(&["models.google/gemini-2.5-flash", "agents.root.toolsets[0].model"])));
        assert_eq!(p("amazon-bedrock"), sorted(sv(&["agents.root.fallback.models[1]", "agents.root.skills.inline[0].model"])));
        assert_eq!(p("dmr"), sv(&["agents.root.compaction_model"]));
        assert_eq!(r.providers.len(), 5);

        assert_eq!(r.toolsets["filesystem"], sv(&["toolsets.fs", "agents.root.toolsets[2]"]));
        assert_eq!(r.toolsets["shell"], sv(&["agents.root.toolsets[0]"]));
        assert_eq!(r.toolsets["mcp"], sv(&["agents.root.toolsets[1]"]));

        let want = BTreeMap::from([
            (Feature::ExternalAgents, sv(&["agents.root.sub_agents[1]"])),
            (Feature::Hooks, sv(&["agents.root.hooks"])),
            (Feature::Skills, sv(&["agents.root.skills"])),
            (Feature::Harness, sv(&["agents.helper.harness"])),
            (Feature::CodeMode, sv(&["agents.helper.code_mode_tools"])),
            (Feature::Toon, sv(&["agents.root.toolsets[0].toon"])),
            (Feature::DeferredTools, sv(&["agents.root.toolsets[1].defer"])),
        ]);
        assert_eq!(r.features, want);
    }

    #[tokio::test]
    async fn test_requirements_check() {
        let r = requires(&cfg(YAML).await);
        let has = |allowed: &'static [&'static str]| move |s: &str| allowed.contains(&s);
        assert!(r
            .check(
                has(&["anthropic", "openai", "google", "amazon-bedrock", "dmr"]),
                has(&["filesystem", "shell", "mcp"]),
                &[Feature::ExternalAgents, Feature::Hooks, Feature::Skills, Feature::Harness, Feature::CodeMode, Feature::Toon, Feature::DeferredTools],
            )
            .is_ok());

        let u = r.check(has(&["anthropic"]), has(&["shell", "filesystem"]), &[Feature::Skills]).unwrap_err();
        assert_eq!(u.providers.len(), 4);
        assert_eq!(u.toolsets.len(), 1);
        assert_eq!(u.features.len(), 6);
        let msg = u.to_string();
        assert!(msg.contains(r#"provider "openai" at models.cheap (provider "mistral"), models.main.title_model"#), "{msg}");
        assert!(msg.contains(r#"toolset type "mcp" at agents.root.toolsets[1]"#), "{msg}");
        assert!(msg.contains(r#"feature "hooks" at agents.root.hooks"#), "{msg}");
        assert!(!msg.contains(r#""anthropic""#));
        assert!(!msg.contains(r#""skills""#));
    }

    #[tokio::test]
    async fn test_requires_first_available_is_deferred() {
        let r = requires(&cfg("models:\n  pick:\n    first_available:\n      - openai/gpt-4o\n      - anthropic/claude-sonnet-5-5\nagents:\n  root:\n    model: pick\n    instruction: hi\n").await);
        assert!(r.providers.is_empty());
    }

    /// Go `routingYAML` fixture (routing_test.go).
    const ROUTING_YAML: &str = r#"
evaluators:
  task_route:
    provider: typesafe
    model: jev-latest
    type: choice
    instructions: Classify the request in input.
    choices:
      simple: Direct.
      complex: Hard.
agents:
  root:
    model: openai/gpt-5-mini
    instruction: route
    routing:
      allowed_agents: [quick, specialist]
      default_agent: quick
    hooks:
      before_agent_run:
        - type: evaluator
          evaluator: task_route
          routing_policy:
            routes: {simple: quick, complex: specialist}
            min_probability: 0.9
  quick:
    model: openai/gpt-5-mini
    instruction: quick
  specialist:
    model: openai/gpt-5
    instruction: specialist
"#;

    /// Go `TestRoutingRequirements` (routing_test.go): routing configs record
    /// the agent_routing feature and only that feature is unmet when hooks
    /// and evaluators are enabled.
    #[tokio::test]
    async fn test_routing_requirements() {
        let c = cfg(ROUTING_YAML).await;
        let reqs = requires(&c);
        assert_eq!(reqs.features[&Feature::AgentRouting], sv(&["agents.root.routing"]));
        assert!(reqs.features.contains_key(&Feature::Hooks));
        assert!(reqs.features.contains_key(&Feature::Evaluators));

        let u = reqs.check(|_| true, |_| true, &[Feature::Hooks, Feature::Evaluators]).unwrap_err();
        assert_eq!(u.features.len(), 1);
        assert_eq!(u.features[0].name, "agent_routing");
        assert_eq!(u.features[0].locations, sv(&["agents.root.routing"]));
    }
}
