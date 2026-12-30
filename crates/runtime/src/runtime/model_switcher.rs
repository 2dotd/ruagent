//! Port of the model-switching half of docker-agent
//! `pkg/runtime/model_switcher.go`: `SetAgentModel` (configured names,
//! alloys, inline `provider/model` refs), `SetAgentThinkingLevel` and
//! `AgentThinkingConfiguration`, over a team and a
//! `modelcatalog.Config`-shaped [`ModelSwitcherConfig`].
//!
//! Additive: a standalone [`ModelSwitcher`] that embedders (ACP) build
//! beside their runtime; `LocalRuntime`'s own trait methods are unchanged.
//!
//! Deviations:
//! - Rust agents hold `Arc<dyn Provider>` without Go's `BaseConfig()`, so
//!   the switcher remembers the [`ModelConfig`]s of every override it
//!   installs (keyed by the override snapshot) and falls back to the
//!   agent's configured default model; an override installed by anyone
//!   else is reported as unknown.
//! - Harness agents and the models.dev Claude-family lookup are not
//!   consulted: thinking support is the network-free local check, as in
//!   Go's `AgentThinkingConfiguration`.
//! - The models catalog (`AvailableModels`) is not part of this port.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use ruagent_config::latest::{self, ModelConfig, ProviderConfig, ThinkingBudget};
use ruagent_core::provider::Provider;
use ruagent_core::{Context, Error, Result};
use ruagent_model::provider::factory::Registry;
use ruagent_model::provider::options;
use ruagent_platform::environment::DynProvider;
use ruagent_platform::modelinfo;
use ruagent_support::effort::Level;

use crate::agent::{Agent, ModelOverrideSnapshot};
use crate::team::Team;

/// Go `modelcatalog.Config` (the fields `SetAgentModel` reads).
#[derive(Clone)]
pub struct ModelSwitcherConfig {
    pub models: BTreeMap<String, ModelConfig>,
    pub providers: BTreeMap<String, ProviderConfig>,
    pub provider_registry: Arc<Registry>,
    pub agent_default_models: BTreeMap<String, String>,
    pub env_provider: DynProvider,
    pub encrypted_config: String,
    pub models_gateway: String,
}

/// Configs of an override this switcher installed.
struct Installed {
    snapshot: ModelOverrideSnapshot,
    configs: Vec<ModelConfig>,
}

/// Model and reasoning selection for a team's agents.
pub struct ModelSwitcher {
    team: Arc<Team>,
    cfg: ModelSwitcherConfig,
    installed: Mutex<HashMap<String, Installed>>,
    /// Go `deferChatGPTAuth` (`WithDeferredChatGPTAuth`).
    defer_chatgpt_auth: std::sync::atomic::AtomicBool,
}

/// The platform env provider seen through the model crate's mirror trait
/// (teamloader's `ModelEnvBridge`).
pub(crate) struct ModelEnvBridge {
    pub(crate) ctx: Context,
    pub(crate) inner: DynProvider,
}

#[async_trait::async_trait]
impl ruagent_model::config::environment::Provider for ModelEnvBridge {
    async fn get(&self, name: &str) -> Option<String> {
        self.inner.get(&self.ctx, name).await
    }
}

fn err(msg: impl Into<String>) -> Error {
    Error::Other(anyhow::anyhow!(msg.into()))
}

/// Go `isAlloyModelConfig`: no provider and a comma-separated model list.
pub fn is_alloy_model_config(cfg: &ModelConfig) -> bool {
    cfg.provider.is_empty() && cfg.model.contains(',')
}

/// Go `isInlineAlloySpec`: at least two comma-separated `provider/model`
/// parts.
pub fn is_inline_alloy_spec(model_ref: &str) -> bool {
    let parts: Vec<&str> = model_ref
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    parts.len() >= 2 && parts.iter().all(|p| p.contains('/'))
}

/// Go `modelSupportsThinkingLocally` (model_switcher.go:296).
pub fn model_supports_thinking_locally(cfg: &ModelConfig) -> bool {
    if cfg
        .thinking_budget
        .as_ref()
        .is_some_and(|b| !b.is_disabled())
    {
        return true;
    }
    if modelinfo::uses_reasoning_effort(&cfg.model) || modelinfo::uses_thinking_level(&cfg.model) {
        return true;
    }
    modelinfo::is_bedrock_claude_id(&cfg.model) || cfg.model.to_lowercase().starts_with("claude-")
}

impl ModelSwitcher {
    pub fn new(team: Arc<Team>, cfg: ModelSwitcherConfig) -> Arc<Self> {
        Arc::new(Self {
            team,
            cfg,
            installed: Mutex::new(HashMap::new()),
            defer_chatgpt_auth: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Go `WithDeferredChatGPTAuth`: ChatGPT providers built by later
    /// switches sign in on first use instead of at construction, so a
    /// picker switch never blocks on a login prompt.
    pub fn with_deferred_chat_gpt_auth(&self) {
        self.defer_chatgpt_auth
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn config(&self) -> &ModelSwitcherConfig {
        &self.cfg
    }

    fn agent(&self, name: &str) -> Result<Arc<Agent>> {
        self.team
            .agent(name)
            .map_err(|e| err(format!("agent not found: {e}")))
    }

    /// Go `createProviderFromConfig` (model_switcher.go:561).
    async fn create_provider(&self, ctx: &Context, cfg: &ModelConfig) -> Result<Arc<dyn Provider>> {
        let mut opts = vec![
            options::with_gateway(self.cfg.models_gateway.clone()),
            options::with_encrypted_config(self.cfg.encrypted_config.clone()),
            options::with_providers(self.cfg.providers.clone()),
        ];
        if self
            .defer_chatgpt_auth
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            opts.push(options::with_deferred_chatgpt_auth());
        }
        if let Some(max) = cfg.max_tokens {
            opts.push(options::with_max_tokens(max));
        }
        let models: HashMap<String, ModelConfig> = self
            .cfg
            .models
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let env = Arc::new(ModelEnvBridge {
            ctx: ctx.clone(),
            inner: self.cfg.env_provider.clone(),
        });
        let provider = self
            .cfg
            .provider_registry
            .new_with_models(ctx, cfg, Some(&models), env, opts)
            .await?;
        Ok(provider as Arc<dyn Provider>)
    }

    /// The config a ref names: a configured model (with its name set) or
    /// an inline `provider/model`.
    fn named_or_inline(&self, model_ref: &str) -> Result<ModelConfig> {
        if let Some(cfg) = self.cfg.models.get(model_ref) {
            let mut cfg = cfg.clone();
            cfg.name = model_ref.to_string();
            return Ok(cfg);
        }
        latest::parse_model_ref(model_ref).map_err(|_| {
            err(format!(
                "invalid model reference {model_ref:?}: expected 'provider/model' format or a named model from config"
            ))
        })
    }

    /// Go `resolveModelRefs`: each comma-separated ref is a configured name
    /// or an inline spec.
    fn expand_refs(&self, refs: &str) -> Result<Vec<ModelConfig>> {
        let configs = refs
            .split(',')
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(|r| self.named_or_inline(r))
            .collect::<Result<Vec<_>>>()?;
        if configs.is_empty() {
            return Err(err("no valid models found in model reference list"));
        }
        Ok(configs)
    }

    async fn install(
        &self,
        ctx: &Context,
        agent_name: &str,
        agent: &Agent,
        configs: Vec<ModelConfig>,
    ) -> Result<ModelOverrideSnapshot> {
        let mut providers = Vec::with_capacity(configs.len());
        for cfg in &configs {
            providers.push(self.create_provider(ctx, cfg).await?);
        }
        let snapshot = agent.set_model_override(providers);
        self.installed.lock().unwrap().insert(
            agent_name.to_string(),
            Installed {
                snapshot: snapshot.clone(),
                configs,
            },
        );
        Ok(snapshot)
    }

    /// Go `setAgentModelInternal` (model_switcher.go:356): `""` clears the
    /// override; otherwise a configured name (alloys expand), an inline
    /// alloy, or an inline `provider/model`. Returns the stored snapshot.
    pub async fn set_agent_model(
        &self,
        ctx: &Context,
        agent_name: &str,
        model_ref: &str,
    ) -> Result<ModelOverrideSnapshot> {
        let agent = self.agent(agent_name)?;
        if model_ref.is_empty() {
            self.installed.lock().unwrap().remove(agent_name);
            return Ok(agent.set_model_override(Vec::new()));
        }
        let configs = if let Some(cfg) = self.cfg.models.get(model_ref) {
            if is_alloy_model_config(cfg) {
                self.expand_refs(&cfg.model)
                    .map_err(|e| err(format!("failed to create alloy model from config: {e}")))?
            } else {
                vec![self.named_or_inline(model_ref)?]
            }
        } else if is_inline_alloy_spec(model_ref) {
            self.expand_refs(model_ref)
                .map_err(|e| err(format!("failed to create inline alloy model: {e}")))?
        } else {
            vec![
                self.named_or_inline(model_ref)
                    .map_err(|e| err(format!("failed to resolve model {model_ref:?}: {e}")))?,
            ]
        };
        self.install(ctx, agent_name, &agent, configs)
            .await
            .map_err(|e| err(format!("failed to create model from config: {e}")))
    }

    /// The configs behind the agent's effective models, when known: the
    /// override this switcher installed, or the configured default.
    pub fn effective_configs(&self, agent_name: &str) -> Option<Vec<ModelConfig>> {
        let agent = self.team.agent(agent_name).ok()?;
        if let Some(installed) = self.installed.lock().unwrap().get(agent_name) {
            if installed.snapshot.ptr_eq(&agent.snapshot_model_override()) {
                return Some(installed.configs.clone());
            }
        }
        if agent.has_model_override() {
            return None;
        }
        let name = self.cfg.agent_default_models.get(agent_name)?;
        let cfg = self.cfg.models.get(name)?;
        if is_alloy_model_config(cfg) {
            return self.expand_refs(&cfg.model).ok();
        }
        let mut cfg = cfg.clone();
        cfg.name = name.clone();
        Some(vec![cfg])
    }

    /// Go `AgentThinkingConfiguration` (model_switcher.go:313): the levels a
    /// single, non-routed, thinking-capable model supports, and the current
    /// level (`None` for unset, adaptive or token budgets).
    pub fn agent_thinking_configuration(&self, agent_name: &str) -> (Vec<Level>, Option<Level>) {
        let Ok(agent) = self.team.agent(agent_name) else {
            return (Vec::new(), None);
        };
        if agent.has_harness() {
            return (Vec::new(), None);
        }
        let Some(configs) = self.effective_configs(agent_name) else {
            return (Vec::new(), None);
        };
        let [cfg] = configs.as_slice() else {
            return (Vec::new(), None);
        };
        let mut capability = cfg.clone();
        // Budget-only recognition disappears when "none" normalizes to nil.
        capability.thinking_budget = None;
        if !cfg.routing.is_empty() || !model_supports_thinking_locally(&capability) {
            return (Vec::new(), None);
        }
        let level = cfg
            .thinking_budget
            .as_ref()
            .and_then(ThinkingBudget::effort_level);
        (
            modelinfo::supported_thinking_levels(&cfg.provider, &cfg.model),
            level,
        )
    }

    /// Go `SetAgentThinkingLevel` (model_switcher.go:69): re-create every
    /// effective provider with the requested effort; the level must be one
    /// the primary model supports.
    pub async fn set_agent_thinking_level(
        &self,
        ctx: &Context,
        agent_name: &str,
        level: Level,
    ) -> Result<Level> {
        self.apply_agent_thinking_level(ctx, agent_name, |supported, _| {
            if !supported.contains(&level) {
                return Err(err(format!(
                    "thinking level {:?} is not supported by this model (supported: {})",
                    level.as_str(),
                    level_names(supported)
                )));
            }
            Ok(level)
        })
        .await
    }

    /// Go `resolveThinkingLevelsForModels`: the primary model's supported
    /// levels and its current level.
    pub fn resolve_thinking_levels_for_models(
        &self,
        configs: &[ModelConfig],
    ) -> Result<(Vec<Level>, Level)> {
        let base = configs
            .first()
            .ok_or_else(|| err("agent has no model configured"))?;
        if !model_supports_thinking_locally(base) {
            return Err(err(format!(
                "model {:?} does not support thinking levels",
                base.model
            )));
        }
        Ok((
            modelinfo::supported_thinking_levels(&base.provider, &base.model),
            current_thinking_level(base),
        ))
    }

    /// Go `resolveAgentThinkingLevels`: the read-only source of truth shared
    /// with the setter, so an offered level is never rejected. Harness agents
    /// resolve through `LocalRuntime::harness_thinking_levels`.
    pub fn resolve_agent_thinking_levels(&self, agent_name: &str) -> Result<(Vec<Level>, Level)> {
        self.agent(agent_name)?;
        let configs = self
            .effective_configs(agent_name)
            .ok_or_else(|| err("agent has no model configured"))?;
        self.resolve_thinking_levels_for_models(&configs)
    }

    /// Go `applyAgentThinkingLevel`: one snapshot of the effective configs is
    /// used for both validation and provider recreation.
    pub async fn apply_agent_thinking_level(
        &self,
        ctx: &Context,
        agent_name: &str,
        pick: impl FnOnce(&[Level], Level) -> Result<Level>,
    ) -> Result<Level> {
        let agent = self.agent(agent_name)?;
        let configs = self
            .effective_configs(agent_name)
            .ok_or_else(|| err("agent has no model configured"))?;
        let (supported, current) = self.resolve_thinking_levels_for_models(&configs)?;
        let level = pick(&supported, current)?;
        let configs = configs
            .into_iter()
            .map(|mut cfg| {
                cfg.thinking_budget = Some(ThinkingBudget {
                    effort: level.as_str().to_string(),
                    tokens: 0,
                });
                cfg
            })
            .collect();
        self.install(ctx, agent_name, &agent, configs)
            .await
            .map_err(|e| err(format!("failed to apply thinking level: {e}")))?;
        tracing::info!(
            agent = agent_name,
            level = level.as_str(),
            "Set agent thinking level"
        );
        Ok(level)
    }
}

/// Go `levelNames`: levels as a comma-separated list for error messages.
pub fn level_names(levels: &[Level]) -> String {
    levels
        .iter()
        .map(|l| l.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Go `currentThinkingLevel`: unset, disabled, token-based or adaptive
/// budgets report `None` so the first cycle step lands on a concrete level.
pub fn current_thinking_level(cfg: &ModelConfig) -> Level {
    cfg.thinking_budget
        .as_ref()
        .and_then(ThinkingBudget::effort_level)
        .unwrap_or(Level::None)
}

#[cfg(test)]
#[path = "model_switcher_tests.rs"]
mod model_switcher_tests;

/// Go `resolveModelRef`: a single provider for a named or inline reference
/// (alloys cannot stand in for one model), so a switcher can back the
/// runtime's per-tool and skill model overrides.
#[async_trait::async_trait]
impl super::model_resolver::ModelResolver for ModelSwitcher {
    async fn resolve(&self, ctx: &Context, model_ref: &str) -> Result<Arc<dyn Provider>> {
        let cfg = self.named_or_inline(model_ref)?;
        if is_alloy_model_config(&cfg) {
            return Err(Error::Other(anyhow::anyhow!(
                "model reference {model_ref:?} is an alloy (multi-model) config and cannot be used as a single model override"
            )));
        }
        self.create_provider(ctx, &cfg).await
    }
}
