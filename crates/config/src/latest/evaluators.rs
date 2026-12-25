//! Port of `pkg/config/latest/evaluators.go` (behaviour; structs in types.rs).

use std::collections::BTreeMap;

use super::types::{Config, CostConfig, EvaluatorConfig, EvaluatorPolicy, ProviderConfig};

/// http(s) URL without credentials, query or fragment (Go `url.Parse` checks).
fn valid_endpoint(raw: &str) -> bool {
    // Go's url.Parse rejects any "%" that is not a valid escape, wherever it
    // appears; the url crate tolerates it, so scan like Go does.
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && !(bytes
                .get(i + 1)
                .is_some_and(|b| b.is_ascii_hexdigit())
                && bytes
                    .get(i + 2)
                    .is_some_and(|b| b.is_ascii_hexdigit()))
        {
            return false;
        }
        i += 1;
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::godur::GoDuration;
    use crate::latest::Duration;

    /// Go `base` in TestEvaluatorConfigValidation.
    fn base() -> EvaluatorConfig {
        EvaluatorConfig {
            provider: "typesafe".into(),
            model: "jev-latest".into(),
            r#type: "boolean".into(),
            instructions: "Does this expose credentials?".into(),
            ..Default::default()
        }
    }

    /// Port of Go TestEvaluatorConfigValidation (all 16 rows).
    #[test]
    fn evaluator_config_validation() {
        let mut choice = base();
        choice.r#type = "choice".into();
        choice.choices = BTreeMap::from([
            ("simple".to_string(), "Routine".to_string()),
            ("complex".to_string(), "Reasoning".to_string()),
        ]);
        let mut score = base();
        score.r#type = "score".into();
        score.levels = vec!["Low".into(), "High".into()];
        let mut blank_provider = base();
        blank_provider.provider = " ".into();
        let mut no_model = base();
        no_model.model = String::new();
        let mut blank_instructions = base();
        blank_instructions.instructions = " ".into();
        let mut bad_type = base();
        bad_type.r#type = "noul".into();
        let mut neg_timeout = base();
        neg_timeout.timeout = Duration(GoDuration::from_secs(-1));
        let mut cred_url = base();
        cred_url.base_url = "https://user:secret@example.com".into();
        let mut query_url = base();
        query_url.base_url = "https://example.com?token=secret".into();
        let mut bool_criteria = base();
        bool_criteria.levels = vec!["yes".into()];
        let mut missing_choices = base();
        missing_choices.r#type = "choice".into();
        let mut empty_choice = base();
        empty_choice.r#type = "choice".into();
        empty_choice.choices =
            BTreeMap::from([(" ".to_string(), String::new()), ("other".to_string(), String::new())]);
        let mut too_many_choices = base();
        too_many_choices.r#type = "choice".into();
        too_many_choices.choices = (0..256)
            .map(|i| ("x".repeat(i + 1), String::new()))
            .collect();
        let mut missing_levels = base();
        missing_levels.r#type = "score".into();
        let mut empty_level = base();
        empty_level.r#type = "score".into();
        empty_level.levels = vec!["low".into(), " ".into()];

        let cases: Vec<(EvaluatorConfig, &str)> = vec![
            (base(), ""),
            (choice, ""),
            (score, ""),
            (blank_provider, "provider and model"),
            (no_model, "provider and model"),
            (blank_instructions, "instructions"),
            (bad_type, "unsupported evaluator type"),
            (neg_timeout, "timeout"),
            (cred_url, "base_url"),
            (query_url, "base_url"),
            (bool_criteria, "cannot define"),
            (missing_choices, "2-255"),
            (empty_choice, "choice names"),
            (too_many_choices, "2-255"),
            (missing_levels, "2-10"),
            (empty_level, "levels must not"),
        ];
        for (i, (cfg, want)) in cases.iter().enumerate() {
            let err = cfg.validate().err();
            if want.is_empty() {
                assert!(err.is_none(), "case {i}: unexpected {err:?}");
            } else {
                let e = err.unwrap_or_else(|| panic!("case {i}: expected error"));
                assert!(e.contains(want), "case {i}: {e:?} lacks {want:?}");
            }
        }
    }

    /// Port of Go TestEvaluatorResolve.
    #[test]
    fn evaluator_resolve() {
        let mut cfg = EvaluatorConfig {
            provider: "corp".into(),
            model: "jev-latest".into(),
            r#type: "boolean".into(),
            instructions: "Assess risk".into(),
            ..Default::default()
        };
        let providers = BTreeMap::from([(
            "corp".to_string(),
            ProviderConfig {
                provider: "typesafe".into(),
                base_url: "https://example.com".into(),
                token_key: "CORP_KEY".into(),
                ..Default::default()
            },
        )]);
        let resolved = cfg.resolve(&providers).expect("valid resolve");
        assert_eq!(resolved.provider, "typesafe");
        assert_eq!(resolved.token_key, "CORP_KEY");
        assert_eq!(resolved.base_url, "https://example.com");
        // Resolve does not mutate the receiver.
        assert_eq!(cfg.provider, "corp");
        assert!(cfg.base_url.is_empty());

        cfg.base_url = "https://override.example.com".into();
        cfg.token_key = "OVERRIDE_KEY".into();
        let resolved = cfg.resolve(&providers).expect("valid resolve");
        assert_eq!(resolved.base_url, cfg.base_url);
        assert_eq!(resolved.token_key, cfg.token_key);

        let err = cfg.resolve(&BTreeMap::new()).expect_err("unknown provider");
        assert!(err.contains("unsupported evaluator provider"), "{err:?}");

        let mut with_api_type = providers.clone();
        with_api_type.insert(
            "corp".to_string(),
            ProviderConfig {
                provider: "typesafe".into(),
                api_type: "openai_responses".into(),
                ..Default::default()
            },
        );
        let err = cfg.resolve(&with_api_type).expect_err("api_type rejected");
        assert!(err.contains("do not support"), "{err:?}");

        cfg.provider = "typesafe".into();
        cfg.token_key = String::new();
        let resolved = cfg.resolve(&BTreeMap::new()).expect("default key");
        assert_eq!(resolved.token_key, "TYPESAFE_API_KEY");

        cfg.provider = "openai".into();
        let resolved = cfg.resolve(&BTreeMap::new()).expect("default key");
        assert_eq!(resolved.token_key, "OPENAI_API_KEY");

        cfg.provider = "corporate".into();
        let corporate = BTreeMap::from([(
            "corporate".to_string(),
            ProviderConfig {
                provider: "openai".into(),
                token_key: "CORP_OPENAI_KEY".into(),
                ..Default::default()
            },
        )]);
        let resolved = cfg.resolve(&corporate).expect("indirection");
        assert_eq!(resolved.provider, "openai");
        assert_eq!(resolved.token_key, "CORP_OPENAI_KEY");
    }

    /// Port of Go TestEvaluatorPolicyValidation (all 8 rows).
    #[test]
    fn evaluator_policy_validation() {
        let ask_true = || BTreeMap::from([("true".to_string(), "ask".to_string())]);
        let cases: Vec<(Option<EvaluatorPolicy>, &str)> = vec![
            (None, "required"),
            (Some(EvaluatorPolicy::default()), "decisions"),
            (
                Some(EvaluatorPolicy {
                    decisions: ask_true(),
                    min_probability: 0.0,
                    fallback: "ask".into(),
                }),
                "min_probability",
            ),
            (
                Some(EvaluatorPolicy {
                    decisions: ask_true(),
                    min_probability: f64::NAN,
                    fallback: "ask".into(),
                }),
                "min_probability",
            ),
            (
                Some(EvaluatorPolicy {
                    decisions: ask_true(),
                    min_probability: f64::INFINITY,
                    fallback: "ask".into(),
                }),
                "min_probability",
            ),
            (
                Some(EvaluatorPolicy {
                    decisions: ask_true(),
                    min_probability: 0.9,
                    fallback: "allow".into(),
                }),
                "fallback",
            ),
            (
                Some(EvaluatorPolicy {
                    decisions: BTreeMap::from([("true".to_string(), "yes".to_string())]),
                    min_probability: 0.9,
                    fallback: "ask".into(),
                }),
                "decisions",
            ),
            (
                Some(EvaluatorPolicy {
                    decisions: ask_true(),
                    min_probability: 0.9,
                    fallback: "deny".into(),
                }),
                "",
            ),
        ];
        for (i, (policy, want)) in cases.iter().enumerate() {
            let err = EvaluatorPolicy::validate(policy.as_ref()).err();
            if want.is_empty() {
                assert!(err.is_none(), "case {i}: unexpected {err:?}");
            } else {
                let e = err.unwrap_or_else(|| panic!("case {i}: expected error"));
                assert!(e.contains(want), "case {i}: {e:?} lacks {want:?}");
            }
        }
    }

    /// Port of Go TestEvaluatorConfigRoundTripAndReferences. Go surfaces the
    /// reference errors from `yaml.Unmarshal` (validation inside
    /// UnmarshalYAML); the Rust port surfaces them from `latest::parse`,
    /// which runs decode-time and full validation together.
    #[test]
    fn evaluator_config_round_trip_and_references() {
        let src = r#"evaluators:
  risk:
    provider: typesafe
    model: jev-latest
    endpoint: https://example.com/development/predict
    type: boolean
    instructions: Does this expose credentials?
    timeout: 2s
    cost:
      input: 0.042
      output: 0
agents:
  root:
    model: openai/gpt-5-mini
    hooks:
      tool_guard:
        - hooks:
            - type: evaluator
              evaluator: risk
              evaluator_policy:
                decisions: {"true": ask, "false": allow}
                min_probability: 0.95
                fallback: ask
"#;
        let cfg = crate::latest::parse(src.as_bytes()).expect("valid config");
        let risk = cfg.evaluators.get("risk").expect("risk evaluator");
        assert_eq!(risk.endpoint, "https://example.com/development/predict");
        assert_eq!(risk.timeout.duration(), GoDuration::from_secs(2));
        assert_eq!(
            risk.cost,
            Some(CostConfig { input: 0.042, ..Default::default() })
        );

        let data = serde_json::to_string(&cfg).expect("marshal");
        let decoded: Config = serde_json::from_str(&data).expect("unmarshal");
        decoded.validate().expect("decoded validates");
        assert_eq!(cfg.evaluators, decoded.evaluators);

        let cases = [
            ("evaluator: risk", "evaluator: missing", "unknown evaluator"),
            ("tool_guard:", "pre_tool_use:", "only supported on tool_guard"),
            ("\"true\": ask", "\"yes\": ask", "unknown boolean outcome"),
            (
                "type: evaluator",
                "type: command\n              command: echo",
                "evaluator fields require",
            ),
        ];
        for (old, replacement, want) in cases {
            let invalid_src = src.replace(old, replacement);
            let err = crate::latest::parse(invalid_src.as_bytes())
                .expect_err(&format!("{old:?}: expected error"));
            let msg = err.to_string();
            assert!(msg.contains(want), "{old:?}: {msg:?} lacks {want:?}");
        }
    }

    /// Port of Go TestEvaluatorCostValidation (4 bad values × 4 fields, then
    /// nil/zero/valid round-trips).
    #[test]
    fn evaluator_cost_validation() {
        let bad_values = [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
        for value in bad_values {
            for field in 0..4 {
                let mut cfg = base();
                cfg.cost = Some(match field {
                    0 => CostConfig { input: value, ..Default::default() },
                    1 => CostConfig { output: value, ..Default::default() },
                    2 => CostConfig { cache_read: value, ..Default::default() },
                    _ => CostConfig { cache_write: value, ..Default::default() },
                });
                let err = cfg.validate().expect_err("validate rejects bad cost");
                assert!(err.contains("cost"), "{value}: {err:?} lacks 'cost'");
                let err = cfg.resolve(&BTreeMap::new()).expect_err("resolve rejects bad cost");
                assert!(err.contains("cost"), "{value}: {err:?} lacks 'cost'");
            }
        }
        let good_costs = [
            None,
            Some(CostConfig::default()),
            Some(CostConfig { input: 0.042, output: 1.0, ..Default::default() }),
        ];
        for cost in good_costs {
            let mut cfg = base();
            cfg.cost = cost.clone();
            cfg.validate().expect("valid cost");
            let data = serde_json::to_string(&cfg).expect("marshal");
            let decoded: EvaluatorConfig = serde_json::from_str(&data).expect("unmarshal");
            assert_eq!(decoded.cost, cost);
        }
    }

    /// Port of Go TestEvaluatorURLValidation (base_url and endpoint × 12
    /// rows). Error text must not leak the secret.
    #[test]
    fn evaluator_url_validation() {
        let cases: &[(&str, bool)] = &[
            ("", true),
            ("https://example.com/development/predict", true),
            ("http://localhost:8000/predict/", true),
            ("/development/predict", false),
            ("ftp://example.com/predict", false),
            ("https://", false),
            ("https://user:private-token@example.com/predict", false),
            ("https://example.com/predict?token=private-token", false),
            ("https://example.com/predict?", false),
            ("https://example.com/predict#private-token", false),
            (" ", false),
            ("https://example.com/%private-token", false),
        ];
        for field in ["base_url", "endpoint"] {
            for (value, valid) in cases {
                let mut cfg = EvaluatorConfig {
                    provider: "typesafe".into(),
                    model: "english".into(),
                    r#type: "boolean".into(),
                    instructions: "Assess risk.".into(),
                    ..Default::default()
                };
                if field == "base_url" {
                    cfg.base_url = value.to_string();
                } else {
                    cfg.endpoint = value.to_string();
                }
                let err = cfg.validate();
                if *valid {
                    assert!(err.is_ok(), "{field} {value:?}: unexpected {err:?}");
                } else {
                    let e = err.expect_err(&format!("{field} {value:?}: expected error"));
                    assert!(e.contains(field), "{field} {value:?}: {e:?} lacks field name");
                    assert!(!e.contains("private-token"), "{field} {value:?}: leaked secret");
                }
            }
        }
    }

    /// Port of Go TestEvaluatorResolveEndpoint.
    #[test]
    fn evaluator_resolve_endpoint() {
        let cfg = EvaluatorConfig {
            provider: "laya".into(),
            model: "english".into(),
            r#type: "boolean".into(),
            instructions: "Assess risk.".into(),
            endpoint: "https://example.com/development/predict".into(),
            ..Default::default()
        };
        let providers = BTreeMap::from([(
            "laya".to_string(),
            ProviderConfig {
                provider: "typesafe".into(),
                base_url: "https://other.example.com".into(),
                token_key: "BASETEN_API_KEY".into(),
                ..Default::default()
            },
        )]);
        let resolved = cfg.resolve(&providers).expect("valid resolve");
        assert_eq!(resolved.endpoint, cfg.endpoint);
        assert_eq!(resolved.base_url, "https://other.example.com");
        assert_eq!(resolved.token_key, "BASETEN_API_KEY");
        assert_eq!(resolved.provider, "typesafe");
        assert_eq!(cfg.provider, "laya");
        assert!(cfg.base_url.is_empty());
    }

    /// Port of Go TestEvaluatorResolveGoogle.
    #[test]
    fn evaluator_resolve_google() {
        let mut cfg = EvaluatorConfig {
            provider: "google".into(),
            model: "gemini-decision-1".into(),
            r#type: "boolean".into(),
            instructions: "Assess risk".into(),
            ..Default::default()
        };
        let resolved = cfg.resolve(&BTreeMap::new()).expect("default key");
        assert_eq!(resolved.token_key, "GOOGLE_API_KEY");

        cfg.token_key = "CUSTOM_KEY".into();
        let resolved = cfg.resolve(&BTreeMap::new()).expect("custom key");
        assert_eq!(resolved.token_key, "CUSTOM_KEY");

        cfg.provider = "corp".into();
        cfg.token_key = String::new();
        let providers = BTreeMap::from([(
            "corp".to_string(),
            ProviderConfig {
                provider: "google".into(),
                token_key: "GEMINI_API_KEY".into(),
                ..Default::default()
            },
        )]);
        let resolved = cfg.resolve(&providers).expect("indirection");
        assert_eq!(resolved.provider, "google");
        assert_eq!(resolved.token_key, "GEMINI_API_KEY");
    }

    /// Port of Go TestEvaluatorResolveGoogleChoiceKeys.
    #[test]
    fn evaluator_resolve_google_choice_keys() {
        let bad_keys = [
            "a".repeat(129),
            " x".to_string(),
            "x ".to_string(),
            "a\tb".to_string(),
            "a\u{00a0}b".to_string(),
        ];
        for key in bad_keys {
            let mut cfg = EvaluatorConfig {
                provider: "google".into(),
                model: "gemini-decision-1".into(),
                r#type: "choice".into(),
                instructions: "Pick".into(),
                choices: BTreeMap::from([
                    (key.clone(), String::new()),
                    ("ok".to_string(), String::new()),
                ]),
                ..Default::default()
            };
            let err = cfg.resolve(&BTreeMap::new()).expect_err("invalid Gemini key");
            assert!(err.contains("not a valid Gemini option key"), "{key:?}: {err:?}");
            cfg.provider = "openai".into();
            assert!(cfg.resolve(&BTreeMap::new()).is_ok(), "{key:?} fine for openai");
        }

        let cfg = EvaluatorConfig {
            provider: "google".into(),
            model: "gemini-decision-1".into(),
            r#type: "choice".into(),
            instructions: "Pick".into(),
            choices: BTreeMap::from([
                ("two words".to_string(), String::new()),
                ("é".repeat(128), String::new()),
            ]),
            ..Default::default()
        };
        assert!(cfg.resolve(&BTreeMap::new()).is_ok());
    }
}
