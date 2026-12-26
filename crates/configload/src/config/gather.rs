//! Port of `pkg/config/gather.go` and `CheckRequiredEnvVars` from
//! `config.go`: which environment variables models, evaluators and MCP
//! toolsets need, so a run can stop early with one clear message.

use std::collections::{BTreeMap, BTreeSet};

use ruagent_config::latest::{self, AuthConfig, HooksConfig, ModelConfig, ProviderConfig};
use ruagent_core::Context;
use ruagent_model::provider::options::{self, Opt};
use ruagent_platform::catalog;
use ruagent_platform::environment::{
    self, is_docker_domain_url, without_chatgpt_login, DynProvider, Provider, RequiredEnvError,
    CHATGPT_TOKEN_ENV_VAR, DOCKER_DESKTOP_TOKEN_ENV,
};
use ruagent_platform_ext::gateway;
use tracing::warn;

use super::effective::effective_compaction_model_ref;
use crate::error::{Error, Result};

/// Go `chatgpt.ProviderName`.
const CHATGPT_PROVIDER: &str = "chatgpt";

pub(crate) type Providers = BTreeMap<String, ProviderConfig>;

/// Go `modelEnvVars`: required names plus those whose value must be an
/// explicit credential (ChatGPT login is not an acceptable source).
#[derive(Default)]
pub(crate) struct ModelEnvVars {
    pub(crate) names: BTreeSet<String>,
    explicit: BTreeSet<String>,
}

impl ModelEnvVars {
    pub(crate) async fn value(&self, ctx: &Context, env: &dyn Provider, name: &str) -> String {
        if self.explicit.contains(name) {
            let v = env.get(&without_chatgpt_login(ctx), name).await.unwrap_or_default();
            return v.trim().to_string();
        }
        env.get(ctx, name).await.unwrap_or_default()
    }
}

/// Go `CheckRequiredEnvVars`: errors when a model, evaluator or MCP
/// toolset variable is missing. A Docker models gateway needs the Desktop
/// token; tool preflight failures are only logged.
pub async fn check_required_env_vars(
    ctx: &Context,
    cfg: &latest::Config,
    models_gateway: &str,
    env: &DynProvider,
    evaluator_opts: &[Opt],
) -> Result<()> {
    if !models_gateway.is_empty() && is_docker_domain_url(models_gateway) {
        let jwt = env.get(ctx, DOCKER_DESKTOP_TOKEN_ENV).await.unwrap_or_default();
        if jwt.is_empty() {
            return Err(Error::GatewayAuthentication);
        }
    }
    let (missing, missing_model_credentials, tool_err) =
        gather_missing_env_vars(ctx, cfg, models_gateway, env, evaluator_opts).await;
    if let Some(e) = tool_err {
        warn!(error = %e, "Failed to preflight toolset environment variables; continuing");
    }
    if !missing.is_empty() {
        return Err(Error::RequiredEnv(RequiredEnvError {
            missing,
            missing_model_credentials,
        }));
    }
    Ok(())
}

pub(crate) async fn gather_missing_env_vars(
    ctx: &Context,
    cfg: &latest::Config,
    models_gateway: &str,
    env: &DynProvider,
    evaluator_opts: &[Opt],
) -> (Vec<String>, bool, Option<String>) {
    let defer = options::apply(evaluator_opts).defer_chatgpt_auth();
    let model_env = gather_env_vars_for_models_impl(ctx, cfg, models_gateway, env, defer).await;
    let mut required = model_env.names.clone();

    let mut opts = vec![options::with_gateway(models_gateway)];
    opts.extend(evaluator_opts.iter().cloned());
    let evaluator_env: BTreeSet<String> = required_evaluator_env_vars(ctx, cfg, env, &opts)
        .await
        .into_iter()
        .collect();
    required.extend(evaluator_env.iter().cloned());

    let (tool_names, tool_err) = match gather_env_vars_for_tools(ctx, cfg).await {
        Ok(n) => (n, None),
        Err((n, e)) => (n, Some(e)),
    };
    required.extend(tool_names);

    let mut missing = Vec::new();
    let mut missing_model_creds = false;
    for e in &required {
        let v = model_env.value(ctx, &**env, e).await;
        if v.is_empty() || (evaluator_env.contains(e) && v.trim().is_empty()) {
            missing.push(e.clone());
            missing_model_creds |= model_env.names.contains(e);
        }
    }
    (missing, missing_model_creds, tool_err)
}

/// Go `GatherEnvVarsForModels`: every model variable, as if no gateway.
pub async fn gather_env_vars_for_models(ctx: &Context, cfg: &latest::Config, env: &DynProvider) -> Vec<String> {
    required_model_env_vars(ctx, cfg, "", env).await
}

/// Go `RequiredModelEnvVars`: with a gateway, only bypassing models count.
pub async fn required_model_env_vars(
    ctx: &Context,
    cfg: &latest::Config,
    models_gateway: &str,
    env: &DynProvider,
) -> Vec<String> {
    model_env_requirements(ctx, cfg, models_gateway, env).await.0
}

/// Go `ModelEnvRequirements`: names plus those needing an explicit value.
pub async fn model_env_requirements(
    ctx: &Context,
    cfg: &latest::Config,
    models_gateway: &str,
    env: &DynProvider,
) -> (Vec<String>, BTreeSet<String>) {
    let r = gather_env_vars_for_models_impl(ctx, cfg, models_gateway, env, false).await;
    (r.names.into_iter().collect(), r.explicit)
}

async fn gather_env_vars_for_models_impl(
    ctx: &Context,
    cfg: &latest::Config,
    models_gateway: &str,
    env: &DynProvider,
    defer_chatgpt: bool,
) -> ModelEnvVars {
    let mut vars = ModelEnvVars::default();
    let bypass_only = !models_gateway.is_empty();
    for agent in cfg.agents.iter() {
        if agent.harness.is_some() {
            continue;
        }
        for name in agent.model.split(',') {
            gather_for_model(ctx, cfg, name.trim(), &mut vars, env, bypass_only, defer_chatgpt).await;
        }
        let r = effective_compaction_model_ref(cfg, agent);
        if r.is_empty() {
            continue;
        }
        if cfg.models.contains_key(&r) {
            gather_for_model(ctx, cfg, &r, &mut vars, env, bypass_only, defer_chatgpt).await;
        } else if let Ok(inline) = latest::parse_model_ref(&r) {
            if !bypass_only || latest::has_custom_base_url(&inline, &cfg.providers) {
                add_for_model_config(ctx, &inline, &cfg.providers, &mut vars, env, defer_chatgpt).await;
            }
        }
    }
    vars
}

async fn gather_for_model(
    ctx: &Context,
    cfg: &latest::Config,
    name: &str,
    vars: &mut ModelEnvVars,
    env: &DynProvider,
    bypass_only: bool,
    defer: bool,
) {
    let model = cfg.models.get(name).cloned().unwrap_or_default();
    let root_bypassed = model.bypass_models_gateway;
    let leaf = if model.routing.is_empty() {
        model.clone()
    } else {
        router_fallback_leaf(cfg, &model)
    };
    let custom = |m: &ModelConfig| latest::has_custom_base_url(m, &cfg.providers);
    if !bypass_only || root_bypassed || leaf.bypass_models_gateway || custom(&leaf) {
        add_for_model_config(ctx, &leaf, &cfg.providers, vars, env, defer).await;
    }
    for rule in &model.routing {
        if let Some(rm) = cfg.models.get(&rule.model) {
            if !bypass_only || root_bypassed || rm.bypass_models_gateway || custom(rm) {
                add_for_model_config(ctx, rm, &cfg.providers, vars, env, defer).await;
            }
        } else if let Some((provider, _)) = rule.model.split_once('/') {
            let inline = ModelConfig {
                provider: provider.into(),
                ..Default::default()
            };
            if !bypass_only || root_bypassed || custom(&inline) {
                add_for_model_config(ctx, &inline, &cfg.providers, vars, env, defer).await;
            }
        }
    }
}

/// Go `routerFallbackLeaf`: the model a router uses when no rule matches.
fn router_fallback_leaf(cfg: &latest::Config, router: &ModelConfig) -> ModelConfig {
    let spec = format!("{}/{}", router.provider, router.model);
    cfg.models.get(&spec).cloned().unwrap_or_else(|| ModelConfig {
        provider: router.provider.clone(),
        model: router.model.clone(),
        ..Default::default()
    })
}

fn or<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.is_empty() {
        b
    } else {
        a
    }
}

/// Go `addEnvVarsForModelConfig`.
pub(crate) async fn add_for_model_config(
    ctx: &Context,
    model: &ModelConfig,
    custom: &Providers,
    vars: &mut ModelEnvVars,
    env: &DynProvider,
    defer_chatgpt: bool,
) {
    for field in [&model.model, &model.base_url] {
        vars.names.extend(environment::refs(field));
    }
    if model.base_url.is_empty() {
        if let Some(p) = custom.get(&model.provider) {
            vars.names.extend(environment::refs(&p.base_url));
        }
    }
    if let Some(auth) = latest::effective_auth(model, custom) {
        vars.names.extend(AuthConfig::env_vars(Some(auth)));
        return;
    }

    let custom_p = custom.get(&model.provider);
    let empty = ProviderConfig::default();
    let provider = custom_p.unwrap_or(&empty);
    if or(&provider.provider, &model.provider) == CHATGPT_PROVIDER {
        let token_key = or(or(&model.token_key, &provider.token_key), CHATGPT_TOKEN_ENV_VAR).to_string();
        let mut base_url = or(&model.base_url, &provider.base_url).to_string();
        if custom_p.is_none() && base_url.is_empty() {
            base_url = catalog::lookup(CHATGPT_PROVIDER).base_url;
        }
        let endpoint = environment::expand(ctx, &base_url, &**env).await;
        let login_endpoint = match &endpoint {
            Ok(e) => {
                let fallback = std::env::var("OPENAI_BASE_URL").unwrap_or_default();
                catalog::is_chatgpt_login_endpoint(or(e, &fallback))
            }
            Err(_) => false,
        };
        if token_key != CHATGPT_TOKEN_ENV_VAR || !login_endpoint {
            vars.names.insert(token_key.clone());
            vars.explicit.insert(token_key);
            return;
        }
        if !defer_chatgpt {
            vars.names.insert(CHATGPT_TOKEN_ENV_VAR.into());
        }
        return;
    }

    if !model.token_key.is_empty() {
        vars.names.insert(model.token_key.clone());
        return;
    }
    if !model.base_url.is_empty() {
        return;
    }
    if let Some(p) = custom_p {
        if !p.token_key.is_empty() {
            vars.names.insert(p.token_key.clone());
        } else if p.base_url.is_empty() {
            let effective = or(&p.provider, "openai");
            add_for_api(ctx, effective, model, &mut vars.names, env).await;
        }
        return;
    }
    if let Some(alias) = catalog::find(&model.provider) {
        if alias.api_type == "google" || alias.api_type == "amazon-bedrock" {
            add_for_api(ctx, &alias.api_type, model, &mut vars.names, env).await;
        } else if let Some(first) = alias.token_env_vars.first() {
            vars.names.insert(effective_token_key(ctx, env, &model.provider, first).await);
        }
        vars.names.extend(environment::refs(&alias.base_url));
    } else {
        add_for_api(ctx, &model.provider, model, &mut vars.names, env).await;
    }
}

/// Go `addEnvVarsForAPI`.
async fn add_for_api(ctx: &Context, provider_type: &str, model: &ModelConfig, required: &mut BTreeSet<String>, env: &DynProvider) {
    match provider_type {
        "openai" => {
            required.insert("OPENAI_API_KEY".into());
        }
        "anthropic" => {
            required.insert("ANTHROPIC_API_KEY".into());
        }
        "google" => {
            let opts = &model.provider_opts;
            if opts.get("project").is_some_and(|v| !v.is_null()) || opts.get("location").is_some_and(|v| !v.is_null()) {
                return;
            }
            let use_vertex = env
                .get(ctx, "GOOGLE_GENAI_USE_VERTEXAI")
                .await
                .is_some_and(|v| parse_go_bool(&v));
            let publisher = opts.get("publisher").and_then(|v| v.as_str()).unwrap_or("");
            if use_vertex || (!publisher.is_empty() && !publisher.eq_ignore_ascii_case("google")) {
                required.insert("GOOGLE_CLOUD_PROJECT".into());
                required.insert("GOOGLE_CLOUD_LOCATION".into());
            } else if env.get(ctx, "GEMINI_API_KEY").await.unwrap_or_default().is_empty() {
                required.insert("GOOGLE_API_KEY".into());
            }
        }
        _ => {}
    }
}

/// Go `strconv.ParseBool` (invalid input is false).
fn parse_go_bool(s: &str) -> bool {
    matches!(s, "1" | "t" | "T" | "TRUE" | "true" | "True")
}

/// Go `effectiveTokenKey`: the first candidate with a non-blank value.
async fn effective_token_key(ctx: &Context, env: &DynProvider, provider: &str, key: &str) -> String {
    for c in catalog::token_keys(provider, key) {
        if env.get(ctx, &c).await.is_some_and(|v| !v.trim().is_empty()) {
            return c;
        }
    }
    key.to_string()
}

/// Go `GatherEnvVarsForTools`: secrets of `docker:` MCP refs that the
/// toolset env does not set. On a catalog failure the names found so far
/// come back with the error.
pub async fn gather_env_vars_for_tools(
    ctx: &Context,
    cfg: &latest::Config,
) -> std::result::Result<Vec<String>, (Vec<String>, String)> {
    let mut required = BTreeSet::new();
    let mut errs = Vec::new();
    for agent in cfg.agents.iter() {
        for ts in &agent.toolsets {
            if ts.r#type != "mcp" || ts.r#ref.is_empty() {
                continue;
            }
            let name = gateway::parse_server_ref(&ts.r#ref);
            match gateway::required_env_vars(ctx, name).await {
                Ok(secrets) => {
                    for s in secrets {
                        match ts.env.get(&s.env) {
                            None => {
                                required.insert(s.env.clone());
                            }
                            Some(v) => required.extend(environment::refs(v)),
                        }
                    }
                }
                Err(e) => errs.push(format!(
                    "reading which secrets the MCP server needs for {}: {e}",
                    ts.r#ref
                )),
            }
        }
    }
    let names: Vec<String> = required.into_iter().collect();
    if errs.is_empty() {
        Ok(names)
    } else {
        Err((names, format!("tool env preflight: {}", errs.join("\n"))))
    }
}

/// Go `RequiredEvaluatorEnvVars`: token keys of evaluators referenced by
/// agent hooks that reach their provider directly (no gateway, no token
/// source).
pub async fn required_evaluator_env_vars(
    ctx: &Context,
    cfg: &latest::Config,
    env: &DynProvider,
    opts: &[Opt],
) -> Vec<String> {
    let mut required = BTreeSet::new();
    for a in cfg.agents.iter() {
        for (_, matchers) in HooksConfig::events(a.hooks.as_ref()) {
            for m in &matchers.0 {
                for hook in &m.hooks.0 {
                    if hook.r#type != "evaluator" {
                        continue;
                    }
                    let Some(def) = cfg.evaluators.get(&hook.evaluator) else { continue };
                    let Ok(resolved) = def.resolve(&cfg.providers) else { continue };
                    // Go options.ForEvaluator: a bypassing evaluator drops the gateway.
                    let mut conn = options::apply(opts);
                    if resolved.bypass_models_gateway {
                        conn = options::apply(&[opts, &[options::with_gateway("")]].concat());
                    }
                    if conn.gateway().is_empty() && conn.token_source().is_none() {
                        required.insert(effective_token_key(ctx, env, &resolved.provider, &resolved.token_key).await);
                    }
                }
            }
        }
    }
    required.into_iter().collect()
}

#[cfg(test)]
#[path = "gather_tests.rs"]
mod tests;
