//! Methods from `pkg/config/latest/types.go`, `internal_state.go` and the
//! small validators that sit next to the structs in Go.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;

use super::types::*;
use super::{
    DEFAULT_RAG_INDEXING_TIMEOUT, STRUCTURED_OUTPUT_MODE_NATIVE, STRUCTURED_OUTPUT_MODE_TOOL,
};
use crate::godur::GoDuration;

/// Opaque loader-owned state on [`Config`] (Go `modelOverrideState any`).
/// It never affects serialization or equality.
#[derive(Clone, Default)]
pub struct InternalState(pub Option<Arc<dyn Any + Send + Sync>>);

impl std::fmt::Debug for InternalState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "InternalState(Some)"
        } else {
            "InternalState(None)"
        })
    }
}

impl PartialEq for InternalState {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Config {
    /// Go `InternalModelOverrideState`.
    pub fn internal_model_override_state(&self) -> Option<&Arc<dyn Any + Send + Sync>> {
        self.model_override_state.0.as_ref()
    }

    /// Go `SetInternalModelOverrideState`.
    pub fn set_internal_model_override_state(&mut self, state: Option<Arc<dyn Any + Send + Sync>>) {
        self.model_override_state = InternalState(state);
    }
}

impl BudgetConfig {
    /// No limit is set, i.e. the block is inert.
    pub fn is_zero(this: Option<&Self>) -> bool {
        this.is_none_or(|b| b.max_cost == 0.0 && b.max_tokens == 0 && b.max_time.is_zero())
    }

    /// Rejects negative limits; all-zero is valid ("no limit").
    pub(crate) fn validate(this: Option<&Self>) -> Result<(), String> {
        let Some(b) = this else { return Ok(()) };
        if b.max_cost < 0.0 {
            return Err(format!("max_cost must not be negative, got {}", b.max_cost));
        }
        if b.max_tokens < 0 {
            return Err(format!(
                "max_tokens must not be negative, got {}",
                b.max_tokens
            ));
        }
        if b.max_time.nanos() < 0 {
            return Err(format!("max_time must not be negative, got {}", b.max_time));
        }
        Ok(())
    }
}

impl CostConfig {
    /// Rejects negative prices; all-zero means "priced, free".
    pub(crate) fn validate(this: Option<&Self>) -> Result<(), String> {
        let Some(c) = this else { return Ok(()) };
        for (name, value) in [
            ("input", c.input),
            ("output", c.output),
            ("cache_read", c.cache_read),
            ("cache_write", c.cache_write),
        ] {
            if value < 0.0 {
                return Err(format!("cost.{name} must not be negative, got {value}"));
            }
        }
        Ok(())
    }
}

impl AgentConfig {
    pub fn get_fallback_models(&self) -> &[String] {
        self.fallback
            .as_ref()
            .map(|f| f.models.as_slice())
            .unwrap_or_default()
    }

    /// redact_secrets defaults to on; only an explicit `false` disables it.
    pub fn redact_secrets_enabled(&self) -> bool {
        self.redact_secrets.unwrap_or(true)
    }

    /// session_compaction defaults to on; only an explicit `false` disables it.
    pub fn session_compaction_enabled(&self) -> bool {
        self.session_compaction.unwrap_or(true)
    }

    pub fn get_fallback_retries(&self) -> i64 {
        self.fallback.as_ref().map(|f| f.retries).unwrap_or(0)
    }

    /// Configured cooldown, or zero (caller applies the default).
    pub fn get_fallback_cooldown(&self) -> GoDuration {
        self.fallback
            .as_ref()
            .map(|f| f.cooldown.0)
            .unwrap_or_default()
    }
}

impl ModelConfig {
    pub fn is_first_available(&self) -> bool {
        self.first_available.is_some()
    }

    /// DisplayModel when alias resolution kept the original name, else Model.
    pub fn display_or_model(&self) -> &str {
        if self.display_model.is_empty() {
            &self.model
        } else {
            &self.display_model
        }
    }

    /// Unload endpoint inherited from the provider config (via provider_opts).
    pub fn unload_api(&self) -> &str {
        self.provider_opts
            .get("unload_api")
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    /// Model-level context_window, or 0 when unset or non-positive.
    pub fn declared_context_window(&self) -> i64 {
        self.context_window.filter(|n| *n > 0).unwrap_or(0)
    }

    /// Model-level context_window, else provider_opts.context_size for dmr.
    pub fn effective_context_window(&self) -> i64 {
        let n = self.declared_context_window();
        if n > 0 {
            return n;
        }
        if self.provider != "dmr" {
            return 0;
        }
        context_size_from_provider_opts(&self.provider_opts)
    }

    /// Expands ${env.X}/${X} in `model` and `base_url` (token_key names a
    /// variable, so it is left alone). The first error stops processing.
    pub fn expand_env<E>(
        &mut self,
        mut expand: impl FnMut(&str) -> Result<String, E>,
    ) -> Result<(), E> {
        for field in [&mut self.model, &mut self.base_url] {
            if field.is_empty() {
                continue;
            }
            *field = expand(field)?;
        }
        Ok(())
    }

    pub(crate) fn validate_context_window(&self) -> Result<(), String> {
        match self.context_window {
            Some(n) if n <= 0 => Err(format!("context_window must be greater than 0, got {n}")),
            _ => Ok(()),
        }
    }
}

/// Go `ContextSizeFromProviderOpts`: a positive `context_size` (number or
/// decimal string), else 0.
pub fn context_size_from_provider_opts(opts: &BTreeMap<String, Value>) -> i64 {
    let n = match opts.get("context_size") {
        Some(Value::Number(n)) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => i,
            (None, Some(_), _) => return 0, // > i64::MAX
            (None, None, Some(f)) => f as i64,
            _ => return 0,
        },
        Some(Value::String(s)) => match s.trim().parse::<i64>() {
            Ok(n) => n,
            Err(_) => return 0,
        },
        _ => return 0,
    };
    n.max(0)
}

impl Toolset {
    pub fn allow_private_ips_enabled(&self) -> bool {
        self.allow_private_ips == Some(true)
    }
}

impl StructuredOutput {
    pub fn tool_mode(this: Option<&Self>) -> bool {
        this.is_some_and(|s| s.mode == STRUCTURED_OUTPUT_MODE_TOOL)
    }

    pub(crate) fn validate(this: Option<&Self>) -> Result<(), String> {
        match this.map(|s| s.mode.as_str()) {
            None
            | Some("")
            | Some(STRUCTURED_OUTPUT_MODE_NATIVE)
            | Some(STRUCTURED_OUTPUT_MODE_TOOL) => Ok(()),
            Some(m) => Err(format!(
                "unsupported mode {m:?} (must be one of: native, tool)"
            )),
        }
    }
}

impl RAGConfig {
    /// respect_vcs defaults to true.
    pub fn get_respect_vcs(&self) -> bool {
        self.respect_vcs.unwrap_or(true)
    }

    /// Omitted → 30m; an explicit 0 means unbounded.
    pub fn get_indexing_timeout(&self) -> GoDuration {
        self.indexing_timeout
            .map(|d| d.0)
            .unwrap_or(DEFAULT_RAG_INDEXING_TIMEOUT)
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.indexing_timeout.is_some_and(|d| d.nanos() < 0) {
            return Err("indexing_timeout must not be negative".into());
        }
        Ok(())
    }
}

impl HooksConfig {
    /// Deep copy (Go `Clone` through JSON; a plain clone is equivalent).
    pub fn clone_opt(this: Option<&Self>) -> Option<Self> {
        this.cloned()
    }
}

/// Go `latest.Bool` (pointer helper for literals).
pub fn bool_ptr(v: bool) -> Option<bool> {
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::latest::{Agents, Duration};
    use serde_json::json;

    #[test]
    fn context_size_shapes() {
        let m = |v: Value| BTreeMap::from([("context_size".to_string(), v)]);
        assert_eq!(context_size_from_provider_opts(&m(json!(8192))), 8192);
        assert_eq!(context_size_from_provider_opts(&m(json!(4096.0))), 4096);
        assert_eq!(context_size_from_provider_opts(&m(json!(" 2048 "))), 2048);
        assert_eq!(context_size_from_provider_opts(&m(json!("x"))), 0);
        assert_eq!(context_size_from_provider_opts(&m(json!(-5))), 0);
        assert_eq!(context_size_from_provider_opts(&m(json!(u64::MAX))), 0);
        assert_eq!(context_size_from_provider_opts(&m(json!(true))), 0);
        assert_eq!(context_size_from_provider_opts(&BTreeMap::new()), 0);
    }

    // ------------------------------------------------------------------
    // Budget validation (Go pkg/config/latest/budget_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestBudgetConfigValidate (all 6 rows).
    #[test]
    fn budget_config_validate() {
        let cases: Vec<(Option<BudgetConfig>, &str)> = vec![
            (None, ""),
            (Some(BudgetConfig::default()), ""),
            (
                Some(BudgetConfig {
                    max_cost: 0.5,
                    max_tokens: 100000,
                    max_time: Duration(GoDuration::from_secs(10 * 60)),
                }),
                "",
            ),
            (Some(BudgetConfig { max_cost: -1.0, ..Default::default() }), "max_cost must not be negative"),
            (Some(BudgetConfig { max_tokens: -5, ..Default::default() }), "max_tokens must not be negative"),
            (
                Some(BudgetConfig {
                    max_time: Duration(GoDuration::from_secs(-1)),
                    ..Default::default()
                }),
                "max_time must not be negative",
            ),
        ];
        for (i, (budget, want)) in cases.iter().enumerate() {
            let err = BudgetConfig::validate(budget.as_ref()).err();
            if want.is_empty() {
                assert!(err.is_none(), "case {i}: unexpected {err:?}");
            } else {
                let e = err.unwrap_or_else(|| panic!("case {i}: expected error"));
                assert!(e.contains(want), "case {i}: {e:?} lacks {want:?}");
            }
        }
    }

    /// Port of Go TestConfigValidateRejectsNegativeBudget.
    #[test]
    fn config_validate_rejects_negative_budget() {
        let cfg = Config {
            agents: Agents(vec![AgentConfig {
                name: "root".into(),
                model: "openai/gpt-4o".into(),
                description: "d".into(),
                instruction: "i".into(),
                ..Default::default()
            }]),
            budget: Some(BudgetConfig { max_cost: -0.5, ..Default::default() }),
            ..Default::default()
        };
        let err = cfg.validate().expect_err("expected error").to_string();
        assert!(err.contains("budget:"), "{err:?}");
        assert!(err.contains("max_cost must not be negative"), "{err:?}");
    }

    /// Port of Go TestNamedBudgetValidationNamesTheBudget.
    #[test]
    fn named_budget_validation_names_the_budget() {
        let cfg = Config {
            agents: Agents(vec![AgentConfig {
                name: "root".into(),
                model: "openai/gpt-4o".into(),
                description: "d".into(),
                instruction: "i".into(),
                ..Default::default()
            }]),
            budgets: BTreeMap::from([(
                "tight".to_string(),
                BudgetConfig { max_cost: -1.0, ..Default::default() },
            )]),
            ..Default::default()
        };
        let err = cfg.validate().expect_err("expected error").to_string();
        assert!(err.contains("budgets.tight:"), "{err:?}");
        assert!(err.contains("max_cost must not be negative"), "{err:?}");
    }

    // ------------------------------------------------------------------
    // Cost validation (Go pkg/config/latest/cost_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestCostConfigValidate (all 7 rows).
    #[test]
    fn cost_config_validate() {
        let cases: Vec<(Option<CostConfig>, &str)> = vec![
            (None, ""),
            (Some(CostConfig::default()), ""),
            (
                Some(CostConfig { input: 2.5, output: 10.0, cache_read: 0.25, cache_write: 3.125 }),
                "",
            ),
            (Some(CostConfig { input: -1.0, ..Default::default() }), "cost.input must not be negative, got -1"),
            (Some(CostConfig { output: -0.5, ..Default::default() }), "cost.output must not be negative, got -0.5"),
            (Some(CostConfig { cache_read: -2.0, ..Default::default() }), "cost.cache_read must not be negative, got -2"),
            (Some(CostConfig { cache_write: -0.1, ..Default::default() }), "cost.cache_write must not be negative, got -0.1"),
        ];
        for (i, (cost, want)) in cases.iter().enumerate() {
            let err = CostConfig::validate(cost.as_ref()).err();
            if want.is_empty() {
                assert!(err.is_none(), "case {i}: unexpected {err:?}");
            } else {
                let e = err.unwrap_or_else(|| panic!("case {i}: expected error"));
                assert!(e.contains(want), "case {i}: {e:?} lacks {want:?}");
            }
        }
    }

    /// Port of Go TestConfigValidateRejectsNegativeCost.
    #[test]
    fn config_validate_rejects_negative_cost() {
        let cfg = Config {
            models: BTreeMap::from([("main".to_string(), ModelConfig {
                provider: "openai".into(),
                model: "gpt-4o".into(),
                cost: Some(CostConfig { input: -1.0, ..Default::default() }),
                ..Default::default()
            })]),
            agents: Agents(vec![AgentConfig {
                name: "root".into(),
                model: "main".into(),
                ..Default::default()
            }]),
            ..Default::default()
        };
        let err = cfg.validate().expect_err("expected error").to_string();
        assert!(err.contains("models.main: cost.input must not be negative"), "{err:?}");
    }
}
