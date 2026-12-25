//! Port of `pkg/config/overrides.go`: CLI `--model` overrides, alloy model
//! expansion and auto-registration of inline `provider/model` refs.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use ruagent_config::latest::{self, ModelConfig};

use crate::error::{Error, Result};

#[derive(Clone, Default)]
struct ModelOverrideReceipt {
    source_policy: Option<bool>,
    eligible: bool,
    expected_post_model: String,
    expected_post_value: ModelConfig,
}

#[derive(Clone)]
struct ModelOverridePolicy {
    model_ref: String,
    parallel_tool_calls: Option<bool>,
}

/// Go `modelOverrideState`, stored on the config behind a mutex because the
/// config only carries an `Arc<dyn Any>` slot.
#[derive(Default)]
struct ModelOverrideState {
    receipts: HashMap<String, ModelOverrideReceipt>,
    policies: HashMap<String, ModelOverridePolicy>,
    last_overrides: Vec<String>,
}

type SharedState = Mutex<ModelOverrideState>;

fn existing_state(cfg: &latest::Config) -> Option<Arc<SharedState>> {
    let any: Arc<dyn Any + Send + Sync> = cfg.internal_model_override_state()?.clone();
    any.downcast::<SharedState>().ok()
}

/// Go `overrideState`.
fn override_state(cfg: &mut latest::Config) -> Arc<SharedState> {
    if let Some(s) = existing_state(cfg) {
        return s;
    }
    let s = Arc::new(SharedState::default());
    cfg.set_internal_model_override_state(Some(s.clone()));
    s
}

fn is_concrete_model_config(m: &ModelConfig) -> bool {
    !m.provider.is_empty()
        && !m.model.is_empty()
        && !m.model.contains(',')
        && m.routing.is_empty()
        && !m.is_first_available()
}

fn source_receipt(
    cfg: &latest::Config,
    state: &mut ModelOverrideState,
    agent: &latest::AgentConfig,
) -> ModelOverrideReceipt {
    if let Some(r) = state.receipts.get(&agent.name) {
        if agent.model == r.expected_post_model
            && cfg.models.get(&agent.model) == Some(&r.expected_post_value)
        {
            return r.clone();
        }
        state.receipts.remove(&agent.name);
    }
    let model = cfg.models.get(&agent.model);
    ModelOverrideReceipt {
        source_policy: model.and_then(|m| m.parallel_tool_calls),
        eligible: agent.harness.is_none() && model.is_some_and(is_concrete_model_config),
        ..Default::default()
    }
}

/// Go `ApplyModelOverridePolicy`: applies an inherited per-agent CLI override
/// policy to a copied model config; the manifest models stay untouched.
pub fn apply_model_override_policy(
    cfg: &latest::Config,
    agent_name: &str,
    model_ref: &str,
    model: &mut ModelConfig,
) {
    let Some(state) = existing_state(cfg) else {
        return;
    };
    let state = state.lock().unwrap();
    match state.policies.get(agent_name) {
        Some(p) if p.model_ref == model_ref => model.parallel_tool_calls = p.parallel_tool_calls,
        _ => {}
    }
}

/// Go `ApplyModelOverrides`: applies CLI model overrides (`agent=spec` or a
/// bare spec for every agent).
pub fn apply_model_overrides(cfg: &mut latest::Config, overrides: &[String]) -> Result<()> {
    if overrides.is_empty() {
        return Ok(());
    }
    let shared = override_state(cfg);
    {
        let state = shared.lock().unwrap();
        if state.last_overrides == overrides && receipts_intact(cfg, &state) {
            return Ok(());
        }
    }
    let invocation_targets: HashSet<String> = cfg.models.keys().cloned().collect();
    let mut receipts: HashMap<String, ModelOverrideReceipt> = HashMap::new();
    {
        let mut state = shared.lock().unwrap();
        for agent in cfg.agents.iter() {
            let r = source_receipt(cfg, &mut state, agent);
            receipts.insert(agent.name.clone(), r);
        }
    }

    for o in overrides {
        apply_single_override(cfg, o)?;
    }
    ensure_models_exist(cfg)?;

    let mut state = shared.lock().unwrap();
    let mut policies = HashMap::new();
    for agent in cfg.agents.iter() {
        let mut receipt = receipts.remove(&agent.name).unwrap_or_default();
        let requested = agent.model.clone();
        let target = cfg.models.get(&requested).cloned().unwrap_or_default();
        if receipt.eligible
            && receipt.source_policy.is_some()
            && !invocation_targets.contains(&requested)
        {
            policies.insert(
                agent.name.clone(),
                ModelOverridePolicy {
                    model_ref: requested.clone(),
                    parallel_tool_calls: receipt.source_policy,
                },
            );
        }
        receipt.expected_post_model = requested;
        receipt.expected_post_value = target;
        state.receipts.insert(agent.name.clone(), receipt);
    }
    state.policies = policies;
    state.last_overrides = overrides.to_vec();
    Ok(())
}

fn receipts_intact(cfg: &latest::Config, state: &ModelOverrideState) -> bool {
    for agent in cfg.agents.iter() {
        let Some(r) = state.receipts.get(&agent.name) else {
            return false;
        };
        if agent.model != r.expected_post_model
            || cfg.models.get(&agent.model) != Some(&r.expected_post_value)
        {
            return false;
        }
    }
    state.receipts.len() == cfg.agents.len()
}

/// Go `applySingleOverride`.
fn apply_single_override(cfg: &mut latest::Config, o: &str) -> Result<()> {
    let o = o.trim();
    if o.is_empty() {
        return Ok(());
    }
    // "root=a,other=b" packs several overrides, but only when every segment
    // has the `agent=` form; "root=a,b" is an alloy spec.
    if o.contains(',') && o.split(',').all(|p| p.contains('=')) {
        for part in o.split(',') {
            apply_single_override(cfg, part)?;
        }
        return Ok(());
    }
    if let Some((agent_name, spec)) = o.split_once('=') {
        let agent_name = agent_name.trim();
        if agent_name.is_empty() {
            return Err(Error::msg(format!("empty agent name in override: {o}")));
        }
        let spec = spec.trim();
        if spec.is_empty() {
            return Err(Error::msg(format!("empty model specification in override: {o}")));
        }
        if !cfg.agents.update(agent_name, |a| a.model = spec.to_string()) {
            return Err(Error::msg(format!("unknown agent '{agent_name}'")));
        }
    } else {
        for a in cfg.agents.iter_mut() {
            a.model = o.to_string();
        }
    }
    Ok(())
}

/// Go `ensureModelsExist`: expands alloy refs on agents and registers inline
/// `provider/model` refs used by agents, routing rules and RAG strategies.
pub(crate) fn ensure_models_exist(cfg: &mut latest::Config) -> Result<()> {
    for i in 0..cfg.agents.len() {
        if cfg.agents[i].harness.is_some() {
            continue;
        }
        let name = cfg.agents[i].name.clone();
        let expanded = expand_alloy_model_ref(cfg, &cfg.agents[i].model)
            .map_err(|e| Error::msg(format!("agent '{name}': {e}")))?;
        cfg.agents[i].model = expanded.clone();
        for m in expanded.split(',') {
            ensure_single_model_exists(cfg, m, &format!("agent '{name}'"))?;
        }
    }

    let routing: Vec<(String, usize, String)> = cfg
        .models
        .iter()
        .flat_map(|(name, m)| {
            m.routing
                .iter()
                .enumerate()
                .map(move |(i, r)| (name.clone(), i, r.model.clone()))
        })
        .collect();
    for (name, i, model) in routing {
        ensure_single_model_exists(cfg, &model, &format!("routing rule {i} in model '{name}'"))?;
    }

    let mut rag_models = Vec::new();
    for (rag_name, rag) in &cfg.rag {
        let Some(rc) = &rag.0.rag_config else { continue };
        for strat in &rc.strategies {
            let Some(raw) = strat.params.get("model") else { continue };
            let Some(model) = raw.as_str() else {
                return Err(Error::msg(format!(
                    "RAG strategy '{}' in RAG '{rag_name}' has non-string model value",
                    strat.r#type
                )));
            };
            rag_models.push((
                model.to_string(),
                format!("RAG strategy '{}' in RAG '{rag_name}'", strat.r#type),
            ));
        }
    }
    for (model, context) in rag_models {
        ensure_single_model_exists(cfg, &model, &context)?;
    }
    Ok(())
}

fn is_alloy_model_config(m: &ModelConfig) -> bool {
    m.provider.is_empty() && m.model.contains(',')
}

/// Go `expandAlloyModelRef`: expands refs to alloy models (recursively) and
/// each part of an already comma-separated ref.
fn expand_alloy_model_ref(cfg: &latest::Config, model_ref: &str) -> Result<String> {
    let model_ref = model_ref.trim();
    if model_ref.is_empty() {
        return Ok(String::new());
    }
    if !model_ref.contains(',') {
        return match cfg.models.get(model_ref) {
            Some(m) if is_alloy_model_config(m) => expand_alloy_model_ref(cfg, &m.model),
            _ => Ok(model_ref.to_string()),
        };
    }
    let mut expanded = Vec::new();
    for part in model_ref.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let e = expand_alloy_model_ref(cfg, part)?;
        if !e.is_empty() {
            expanded.push(e);
        }
    }
    Ok(expanded.join(","))
}

/// Go `ensureSingleModelExists`: registers shorthand `provider/model` IDs.
fn ensure_single_model_exists(cfg: &mut latest::Config, name: &str, context: &str) -> Result<()> {
    let name = name.trim();
    // "auto" is resolved at runtime.
    if name.is_empty() || name == "auto" || cfg.models.contains_key(name) {
        return Ok(());
    }
    let parsed = latest::parse_model_ref(name)
        .map_err(|_| Error::msg(format!("{context} references non-existent model '{name}'")))?;
    cfg.models.insert(name.to_string(), parsed);
    Ok(())
}

#[cfg(test)]
#[path = "overrides_tests.rs"]
mod tests;
