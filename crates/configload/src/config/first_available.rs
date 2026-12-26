//! Port of `pkg/config/first_available.go`: resolve reachable
//! `first_available` model selectors into concrete provider/model
//! definitions by selecting the first candidate whose credentials are
//! configured. The config is mutated in place so the rest of the pipeline
//! (env-var gathering, model instantiation, runtime switching) sees regular
//! model definitions for models that can be reached from agents, fallbacks,
//! tool model overrides, skills, RAG reranking, or routing.
//!
//! Candidates are tried in order. A candidate is considered available when
//! all the environment variables it requires are set; local providers (dmr,
//! ollama) require none and therefore make reliable final fallbacks. When a
//! models gateway is configured, the first candidate is selected since the
//! gateway supplies the credentials. If interactive ChatGPT authentication
//! is enabled, a candidate that only needs that login can be used after all
//! available choices.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use ruagent_config::latest::{self, ModelConfig};
use ruagent_core::Context;
use ruagent_model::provider::options::{self, Opt};
use ruagent_platform::catalog;
use ruagent_platform::environment::{secret_sources_help, DynProvider, MODEL_SETUP_DOCS_URL};
use tracing::debug;

use super::effective::{effective_compaction_model_ref, effective_title_model_ref};
use super::gather::{add_for_model_config, ModelEnvVars};
use crate::error::{Error, Result};

/// Go `ResolveFirstAvailableModels`.
pub async fn resolve_first_available_models(
    ctx: &Context,
    cfg: &mut latest::Config,
    models_gateway: &str,
    env: &DynProvider,
    opts: &[Opt],
) -> Result<()> {
    // Snapshot which models are selectors before mutating the map, so the
    // nested-selector check is independent of map iteration order.
    let selectors: BTreeSet<String> = cfg
        .models
        .iter()
        .filter(|(_, m)| m.is_first_available())
        .map(|(name, _)| name.clone())
        .collect();
    if selectors.is_empty() {
        return Ok(());
    }

    let model_opts = options::apply(opts);
    let defer_chatgpt_auth = model_opts.defer_chatgpt_auth();
    let reachable = reachable_first_available_models(cfg, &selectors);
    for name in &reachable {
        resolve_first_available_model(ctx, cfg, name, &selectors, models_gateway, env, defer_chatgpt_auth).await?;
    }

    // Determine the effective title model only after the agent's primary
    // selectors are resolved: a winning candidate may carry its own
    // title_model (which can name another selector), and a title_model on an
    // unused fallback model must not be resolved.
    for name in &reachable_title_model_selectors(cfg, &selectors) {
        if reachable.contains(name) {
            continue;
        }
        resolve_first_available_model(ctx, cfg, name, &selectors, models_gateway, env, defer_chatgpt_auth).await?;
    }

    Ok(())
}

/// Go `resolveFirstAvailableModel`.
async fn resolve_first_available_model(
    ctx: &Context,
    cfg: &mut latest::Config,
    name: &str,
    selectors: &BTreeSet<String>,
    models_gateway: &str,
    env: &DynProvider,
    defer_chatgpt_auth: bool,
) -> Result<()> {
    let m = cfg.models.get(name).cloned().unwrap_or_default();
    let (mut chosen, selected) =
        match select_first_available(ctx, cfg, m.first_available.as_deref().unwrap_or_default(), selectors, models_gateway, env, defer_chatgpt_auth)
            .await
        {
            Ok(v) => v,
            Err(e) => {
                if e.missing_model_credentials() {
                    return Err(e);
                }
                return Err(e.wrap(format!("model '{name}'")));
            }
        };

    debug!(
        model_name = name,
        selected = %selected,
        provider = %chosen.provider,
        model = %chosen.model,
        "Resolved first_available model"
    );
    // The selector's description documents the selection itself; keep it over
    // the chosen candidate's own description.
    if !m.description.is_empty() {
        chosen.description = m.description;
    }
    cfg.models.insert(name.to_string(), chosen);
    Ok(())
}

/// Go `reachableFirstAvailableModels`.
fn reachable_first_available_models(
    cfg: &latest::Config,
    selectors: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut reachable = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut has_root_reference = false;

    for agent in cfg.agents.iter() {
        if agent.harness.is_none() {
            let mut refs: Vec<String> = agent.model.split(',').map(str::to_string).collect();
            refs.extend(agent.get_fallback_models().iter().cloned());
            // The effective compaction model (agent > model > provider
            // precedence) may name a selector too.
            refs.push(effective_compaction_model_ref(cfg, agent));
            visit_refs(cfg, selectors, &refs, &mut seen, &mut reachable, &mut has_root_reference);
        }

        let mut tool_refs = Vec::new();
        for toolset in &agent.toolsets {
            tool_refs.push(toolset.model.clone());
            if let Some(rag) = &toolset.rag_config {
                if let Some(reranking) = &rag.results.reranking {
                    tool_refs.push(reranking.model.clone());
                }
            }
        }
        visit_refs(cfg, selectors, &tool_refs, &mut seen, &mut reachable, &mut has_root_reference);

        let skill_refs: Vec<String> = agent
            .skills
            .inline
            .iter()
            .filter(|skill| skill.context == "fork")
            .map(|skill| skill.model.clone())
            .collect();
        visit_refs(cfg, selectors, &skill_refs, &mut seen, &mut reachable, &mut has_root_reference);
    }

    if !has_root_reference {
        return selectors.clone();
    }

    reachable
}

/// Go `reachableTitleModelSelectors`: the first_available selectors
/// referenced by the effective title model of each agent after the agent's
/// primary selectors have been resolved. A title_model that names a selector
/// must be resolved before the teamloader instantiates it, but only the
/// effective title reference is visited: a title_model on an unused fallback
/// model is not.
fn reachable_title_model_selectors(
    cfg: &latest::Config,
    selectors: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut reachable = BTreeSet::new();
    let mut seen = BTreeSet::new();
    // Go's title visit tracks no root-reference flag; the bool is discarded.
    let mut has_root_reference = false;

    for agent in cfg.agents.iter() {
        if agent.harness.is_none() {
            let r = effective_title_model_ref(cfg, agent);
            visit_refs(cfg, selectors, &[r], &mut seen, &mut reachable, &mut has_root_reference);
        }
    }

    reachable
}

/// Shared reference walker for both reachability passes: trim, skip empty or
/// already-seen refs, mark a root reference, then follow selectors (recording
/// them) or routing rules.
fn visit_refs(
    cfg: &latest::Config,
    selectors: &BTreeSet<String>,
    refs: &[String],
    seen: &mut BTreeSet<String>,
    reachable: &mut BTreeSet<String>,
    has_root: &mut bool,
) {
    for r in refs {
        let r = r.trim();
        if r.is_empty() || seen.contains(r) {
            continue;
        }
        *has_root = true;
        seen.insert(r.to_string());

        let Some(model) = cfg.models.get(r) else {
            continue;
        };
        if selectors.contains(r) {
            reachable.insert(r.to_string());
            continue;
        }
        let routed: Vec<String> = model.routing.iter().map(|rule| rule.model.clone()).collect();
        visit_refs(cfg, selectors, &routed, seen, reachable, has_root);
    }
}

/// Go `selectFirstAvailable`: the config of the first candidate that has
/// credentials configured, along with the reference that was selected.
async fn select_first_available(
    ctx: &Context,
    cfg: &latest::Config,
    refs: &[String],
    selectors: &BTreeSet<String>,
    models_gateway: &str,
    env: &DynProvider,
    defer_chatgpt_auth: bool,
) -> Result<(ModelConfig, String)> {
    let mut missing_by_candidate: Vec<MissingCandidate> = Vec::new();
    let mut login: Option<(ModelConfig, String)> = None;

    for r in refs {
        let r = r.trim();
        if r.is_empty() {
            continue;
        }

        let candidate = resolve_candidate(cfg, r, selectors)?;

        let missing = model_missing_credentials(ctx, cfg, &candidate, models_gateway, env).await?;
        if missing.is_empty() {
            return Ok((candidate, r.to_string()));
        }
        if defer_chatgpt_auth && login.is_none() {
            let required = required_env_vars_for_model_config(ctx, &candidate, cfg, env, true).await?;
            if !missing.iter().any(|name| required.names.contains(name)) {
                login = Some((candidate.clone(), r.to_string()));
            }
        }
        missing_by_candidate.push(MissingCandidate {
            r#ref: r.to_string(),
            missing,
        });
    }

    if let Some((candidate, r)) = login {
        return Ok((candidate, r));
    }
    if !missing_by_candidate.is_empty() {
        return Err(first_available_missing_env_error(&missing_by_candidate));
    }
    Err(Error::msg(format!(
        "no first_available candidate has credentials configured (tried: {})",
        refs.join(", ")
    )))
}

/// Go `firstAvailableMissingCandidate`.
struct MissingCandidate {
    r#ref: String,
    missing: Vec<String>,
}

/// Go `firstAvailableMissingEnvError` message. The error variant lives in
/// [`crate::error::Error`] as [`Error::FirstAvailableMissingEnv`]; its
/// `missing_model_credentials()` classification mirrors Go's
/// `MissingModelCredentials() bool` method (first_available candidates are
/// models by definition, so it is always true).
fn first_available_missing_env_error(candidates: &[MissingCandidate]) -> Error {
    let mut msg = String::from(
        "No 'first_available' candidate has credentials configured.\n\
Set the environment variables for at least one candidate:\n",
    );
    let mut example = "OPENAI_API_KEY";
    for (i, candidate) in candidates.iter().enumerate() {
        let _ = writeln!(msg, " - {}: {}", candidate.r#ref, candidate.missing.join(", "));
        if i == 0 && !candidate.missing.is_empty() {
            example = candidate.missing[0].as_str();
        }
    }
    msg.push('\n');
    msg.push_str(&secret_sources_help(example));
    msg.push_str("\nOr run `docker agent setup` to configure a provider or local model interactively.\n");
    let _ = writeln!(msg, "Step-by-step model setup (API key or local): {MODEL_SETUP_DOCS_URL}");
    Error::FirstAvailableMissingEnv(msg)
}

/// Go `resolveCandidate`: a candidate reference is first looked up as a
/// named model; otherwise it is parsed as an inline "provider/model" spec. A
/// candidate that is itself a first_available selector is rejected to avoid
/// recursive selectors.
fn resolve_candidate(cfg: &latest::Config, r: &str, selectors: &BTreeSet<String>) -> Result<ModelConfig> {
    if selectors.contains(r) {
        return Err(Error::msg(format!(
            "first_available candidate '{r}' is itself a first_available selector"
        )));
    }
    if let Some(mc) = cfg.models.get(r) {
        validate_candidate_provider(cfg, r, &mc.provider)?;
        return Ok(mc.clone());
    }

    let parsed = latest::parse_model_ref(r).map_err(|_| {
        Error::msg(format!(
            "first_available candidate '{r}' is not a known model nor a valid 'provider/model' spec"
        ))
    })?;
    validate_candidate_provider(cfg, r, &parsed.provider)?;
    Ok(parsed)
}

fn validate_candidate_provider(cfg: &latest::Config, r: &str, provider: &str) -> Result<()> {
    if provider.is_empty() || catalog::is_known_provider(provider) {
        return Ok(());
    }
    if cfg.providers.contains_key(provider) {
        return Ok(());
    }
    Err(Error::msg(format!(
        "first_available candidate '{r}' uses unknown provider '{provider}'"
    )))
}

/// Go `modelMissingCredentials`: the credentials required by a model that
/// are not configured in the environment. Models that require no env vars
/// (e.g. local dmr/ollama providers) have no missing credentials and are
/// considered available. When a gateway is configured, credentials are
/// supplied by the gateway — except for candidates that bypass it (explicit
/// bypass_models_gateway or a custom base_url, which implies the bypass) and
/// therefore still need their own credentials.
async fn model_missing_credentials(
    ctx: &Context,
    cfg: &latest::Config,
    model: &ModelConfig,
    models_gateway: &str,
    env: &DynProvider,
) -> Result<Vec<String>> {
    if !models_gateway.is_empty() && !model.bypass_models_gateway && !latest::has_custom_base_url(model, &cfg.providers)
    {
        return Ok(Vec::new());
    }

    let required = required_env_vars_for_model_config(ctx, model, cfg, env, false).await?;

    let mut missing = Vec::new();
    for name in &required.names {
        if required.value(ctx, env, name).await.is_empty() {
            debug!(
                env = %name,
                provider = %model.provider,
                model = %model.model,
                "First-available candidate missing credentials"
            );
            missing.push(name.clone());
        }
    }
    Ok(missing)
}

/// Go `requiredEnvVarsForModelConfig`.
async fn required_env_vars_for_model_config(
    ctx: &Context,
    model: &ModelConfig,
    cfg: &latest::Config,
    env: &DynProvider,
    defer_chatgpt_auth: bool,
) -> Result<ModelEnvVars> {
    let mut required = ModelEnvVars::default();
    add_for_model_config(ctx, model, &cfg.providers, &mut required, env, defer_chatgpt_auth).await;

    for rule in &model.routing {
        let rule_model = resolve_routing_rule_model(cfg, &rule.model)?;
        add_for_model_config(ctx, &rule_model, &cfg.providers, &mut required, env, defer_chatgpt_auth).await;
    }

    Ok(required)
}

/// Go `resolveRoutingRuleModel`.
fn resolve_routing_rule_model(cfg: &latest::Config, r: &str) -> Result<ModelConfig> {
    if let Some(model) = cfg.models.get(r) {
        if model.is_first_available() {
            return Err(Error::msg(format!(
                "routing target '{r}' is a first_available selector and cannot be used as a first_available candidate dependency"
            )));
        }
        if !model.routing.is_empty() {
            return Err(Error::msg(format!(
                "routing target '{r}' has routing rules and cannot be used as a first_available candidate dependency"
            )));
        }
        validate_candidate_provider(cfg, r, &model.provider)?;
        return Ok(model.clone());
    }

    let parsed = latest::parse_model_ref(r).map_err(|_| {
        Error::msg(format!(
            "routing target '{r}' is not a known model nor a valid 'provider/model' spec"
        ))
    })?;
    validate_candidate_provider(cfg, r, &parsed.provider)?;
    Ok(parsed)
}

#[cfg(test)]
#[path = "first_available_tests.rs"]
mod tests;
