//! Port of `pkg/config/latest/evaluators.go` (behaviour; structs in types.rs).

use std::collections::BTreeMap;

use super::types::{Config, CostConfig, EvaluatorConfig, EvaluatorPolicy, ProviderConfig};

/// http(s) URL without credentials, query or fragment (Go `url.Parse` checks).
fn valid_endpoint(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw) else {
        return false;
    };
    (u.scheme() == "http" || u.scheme() == "https")
        && u.host_str().is_some_and(|h| !h.is_empty())
        && u.username().is_empty()
        && u.password().is_none()
        && u.query().is_none()
        && u.fragment().is_none()
}

impl EvaluatorConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.provider.trim().is_empty() || self.model.trim().is_empty() {
            return Err("provider and model are required".into());
        }
        if self.instructions.trim().is_empty() {
            return Err("instructions are required".into());
        }
        if self.timeout.nanos() < 0 {
            return Err("timeout must not be negative".into());
        }
        CostConfig::validate(self.cost.as_ref())?;
        if let Some(c) = &self.cost {
            if [c.input, c.output, c.cache_read, c.cache_write]
                .iter()
                .any(|p| !p.is_finite())
            {
                return Err("cost prices must be finite".into());
            }
        }
        for (name, value) in [("base_url", &self.base_url), ("endpoint", &self.endpoint)] {
            if !value.is_empty() && !valid_endpoint(value) {
                return Err(format!(
                    "{name} must be an HTTP(S) URL without credentials, query, or fragment"
                ));
            }
        }
        match self.r#type.as_str() {
            "boolean" => {
                if !self.choices.is_empty() || !self.levels.is_empty() {
                    return Err("boolean evaluators cannot define choices or levels".into());
                }
            }
            "choice" => {
                if self.choices.len() < 2 || self.choices.len() > 255 || !self.levels.is_empty() {
                    return Err("choice evaluators require 2-255 choices and no levels".into());
                }
                if self.choices.keys().any(|c| c.trim().is_empty()) {
                    return Err("choice names must not be empty".into());
                }
            }
            "score" => {
                if self.levels.len() < 2 || self.levels.len() > 10 || !self.choices.is_empty() {
                    return Err("score evaluators require 2-10 levels and no choices".into());
                }
                if self.levels.iter().any(|l| l.trim().is_empty()) {
                    return Err("score levels must not be empty".into());
                }
            }
            t => {
                return Err(format!(
                    "unsupported evaluator type {t:?} (expected boolean, choice, or score)"
                ))
            }
        }
        Ok(())
    }

    /// Applies a named provider definition and default token keys, then validates.
    pub fn resolve(
        &self,
        providers: &BTreeMap<String, ProviderConfig>,
    ) -> Result<EvaluatorConfig, String> {
        let mut e = self.clone();
        if let Some(p) = providers.get(&e.provider) {
            if p.auth.is_some() || !p.api_type.is_empty() {
                return Err("evaluator providers do not support auth or api_type".into());
            }
            e.provider = p.provider.clone();
            if e.base_url.is_empty() {
                e.base_url = p.base_url.clone();
            }
            if e.token_key.is_empty() {
                e.token_key = p.token_key.clone();
            }
        }
        let default_key = match e.provider.as_str() {
            "typesafe" => "TYPESAFE_API_KEY",
            "openai" => "OPENAI_API_KEY",
            "google" => "GOOGLE_API_KEY",
            other => return Err(format!("unsupported evaluator provider {other:?}")),
        };
        if e.token_key.is_empty() {
            e.token_key = default_key.into();
        }
        e.validate()?;
        if e.provider == "google" {
            if let Some(c) = e.choices.keys().find(|c| !valid_google_option_key(c)) {
                return Err(format!(
                    "choice name {c:?} is not a valid Gemini option key"
                ));
            }
        }
        Ok(e)
    }
}

fn valid_google_option_key(key: &str) -> bool {
    if key.chars().count() > 128 || key.trim() != key {
        return false;
    }
    !key.chars()
        .any(|r| r.is_control() || (!r.is_ascii() && r.is_whitespace()))
}

impl EvaluatorPolicy {
    pub fn validate(this: Option<&Self>) -> Result<(), String> {
        let Some(p) = this else {
            return Err("evaluator_policy is required".into());
        };
        if p.decisions.is_empty() {
            return Err("evaluator_policy.decisions must not be empty".into());
        }
        if !p.min_probability.is_finite() || p.min_probability <= 0.0 || p.min_probability > 1.0 {
            return Err(
                "evaluator_policy.min_probability must be greater than 0 and at most 1".into(),
            );
        }
        if p.fallback != "ask" && p.fallback != "deny" {
            return Err("evaluator_policy.fallback must be ask or deny".into());
        }
        if p.decisions
            .values()
            .any(|d| d != "allow" && d != "ask" && d != "deny")
        {
            return Err("evaluator_policy decisions must be allow, ask, or deny".into());
        }
        Ok(())
    }

    fn validate_evaluator(this: Option<&Self>, e: &EvaluatorConfig) -> Result<(), String> {
        Self::validate(this)?;
        if e.r#type == "score" {
            return Err(
                "tool guards require a boolean or choice evaluator; score assessments are available through the Go API".into(),
            );
        }
        for key in this.unwrap().decisions.keys() {
            if e.r#type == "boolean" {
                if key != "true" && key != "false" {
                    return Err(format!(
                        "unknown boolean outcome {key:?} (expected true or false)"
                    ));
                }
            } else if !e.choices.contains_key(key) {
                return Err(format!("unknown evaluator choice {key:?}"));
            }
        }
        Ok(())
    }
}

impl Config {
    pub fn validate_evaluators(&self) -> Result<(), String> {
        for (name, def) in &self.evaluators {
            if name.trim().is_empty() {
                return Err("evaluator names must not be empty".into());
            }
            def.validate()
                .map_err(|e| format!("evaluators.{name}: {e}"))?;
        }
        for a in self.agents.iter() {
            for (event, matchers) in super::types::HooksConfig::events(a.hooks.as_ref()) {
                for matcher in matchers.iter() {
                    for hook in matcher.hooks.iter() {
                        if hook.r#type != "evaluator" {
                            continue;
                        }
                        let Some(def) = self.evaluators.get(&hook.evaluator) else {
                            return Err(format!(
                                "agents.{}.hooks.{event}: unknown evaluator {:?}",
                                a.name, hook.evaluator
                            ));
                        };
                        if hook.routing_policy.is_some() {
                            continue; // validated with the agent's routing declaration
                        }
                        EvaluatorPolicy::validate_evaluator(hook.evaluator_policy.as_ref(), def)
                            .map_err(|e| format!("agents.{}.hooks.{event}: {e}", a.name))?;
                    }
                }
            }
        }
        self.validate_routing()
    }
}
