//! Port of `pkg/evaluation/judge_factory.go`.

use std::sync::Arc;

use ruagent_config::latest::{self, EvaluatorConfig};
use ruagent_core::provider::Provider;
use ruagent_core::Context;
use ruagent_model::provider::options;

use super::error::{Error, Result};
use super::judge::Judge;
use super::judge_evaluator::{EvaluatorJudge, RELEVANCE_EVALUATOR_INSTRUCTIONS};
use super::judge_llm::judge_response_schema;
use super::runtime_config::{merge_global_providers, EvaluatorOptions, ModelEnv, RuntimeConfig};
use super::types::Config;

/// Judge types select the protocol used for relevance assessments.
pub const JUDGE_TYPE_LLM: &str = "llm";
pub const JUDGE_TYPE_EVALUATOR: &str = "evaluator";

/// Go `createJudge`: `None` when no judge model is configured.
pub(crate) async fn create_judge(
    ctx: &Context,
    cfg: &Config,
    run_config: &RuntimeConfig,
    agent_config: Option<&latest::Config>,
) -> Result<Option<Judge>> {
    let concurrency = i64::try_from(cfg.concurrency).unwrap_or(i64::MAX);
    match cfg.judge_type.as_str() {
        "" | JUDGE_TYPE_LLM => {
            let model = create_judge_model(ctx, &cfg.judge_model, run_config).await?;
            Ok(model.map(|m| Judge::new(m, concurrency)))
        }
        JUDGE_TYPE_EVALUATOR => {
            if cfg.judge_model.is_empty() {
                return Ok(None);
            }
            let named = agent_config.and_then(|c| c.evaluators.get(&cfg.judge_model));
            let def = match named {
                Some(def) => def.clone(),
                None => {
                    let r = latest::parse_model_ref(&cfg.judge_model).map_err(|_| {
                        Error::msg(format!(
                            "invalid evaluator judge model {:?}: expected 'provider/model' or a named evaluator",
                            cfg.judge_model
                        ))
                    })?;
                    EvaluatorConfig {
                        provider: r.provider,
                        model: r.model,
                        r#type: "boolean".into(),
                        instructions: RELEVANCE_EVALUATOR_INSTRUCTIONS.into(),
                        ..Default::default()
                    }
                }
            };
            if def.r#type != "boolean" {
                return Err(Error::msg(format!(
                    "evaluator judge {:?} must use type boolean",
                    cfg.judge_model
                )));
            }
            let providers = match agent_config {
                // Agent definitions win over user-level connection defaults.
                Some(agent) => {
                    let mut merged = agent.providers.clone();
                    merge_global_providers(&mut merged, &run_config.providers);
                    merged
                }
                None => run_config.providers.clone(),
            };
            let resolved = def
                .resolve(&providers)
                .map_err(|e| Error::msg(e).wrap("resolving evaluator judge"))?;
            let opts = EvaluatorOptions {
                gateway: run_config.models_gateway.clone(),
                encrypted_config: run_config.encrypted_config.clone(),
            };
            // The CLI injects `ProviderEvaluatorFactory` (Go
            // `evaluatorprovider.New`), as it injects the provider registry.
            let factory = run_config.evaluator_factory.clone().ok_or_else(|| {
                Error::msg("no evaluator provider is available").wrap("creating evaluator judge")
            })?;
            let client = factory
                .new_evaluator(ctx, &resolved, run_config.env_provider(), &opts)
                .await
                .map_err(|e| e.wrap("creating evaluator judge"))?;
            Ok(Some(Judge::with_backend(
                Arc::new(EvaluatorJudge { client }),
                concurrency,
            )))
        }
        other => Err(Error::msg(format!(
            "invalid judge type {other:?}: expected llm or evaluator"
        ))),
    }
}

/// Go `createJudgeModel`: a provider for `provider/model`, `None` when empty.
pub(crate) async fn create_judge_model(
    ctx: &Context,
    judge_model: &str,
    run_config: &RuntimeConfig,
) -> Result<Option<Arc<dyn Provider>>> {
    if judge_model.is_empty() {
        return Ok(None);
    }
    let cfg = latest::parse_model_ref(judge_model).map_err(|_| {
        Error::msg(format!(
            "invalid judge model format {judge_model:?}: expected 'provider/model'"
        ))
    })?;
    let mut opts = vec![options::with_structured_output(Some(
        judge_response_schema(),
    ))];
    if !run_config.models_gateway.is_empty() {
        opts.push(options::with_gateway(run_config.models_gateway.clone()));
    }
    let env = Arc::new(ModelEnv(run_config.env_provider()));
    let model = run_config
        .provider_registry_or_default()
        .new_provider(ctx, &cfg, env, opts)
        .await
        .map_err(|e| Error::from(e).wrap("creating judge model"))?;
    let model: Arc<dyn Provider> = model;
    Ok(Some(model))
}
