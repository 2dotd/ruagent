//! Port of `pkg/hooks/evaluator_handler.go` and `evaluator_routing.go`:
//! `type: evaluator` hooks for tool_guard and the control events.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context as _};
use async_trait::async_trait;
use ruagent_config::latest::{EvaluatorPolicy, RoutingPolicy};
use ruagent_core::context::Context;
use serde_json::{json, Map, Value};

use crate::config::{event_contract, Hook};
use crate::evaluator::{is_terminal, probability_sum_within, Evaluator, EvaluatorResult};
use crate::handler::{Handler, HandlerEnv, HandlerFactory, HandlerResult};
use crate::types::{
    Decision, EventType, HookSpecificOutput, Input, Output, Transition, TRANSITION_ACTION_ROUTE,
};

/// Fallback reasons reported in route metadata (categories, never error text).
pub const FALLBACK_EVALUATOR_FAILED: &str = "evaluator_failed";
pub const FALLBACK_INVALID_RESULT: &str = "invalid_result";
pub const FALLBACK_UNKNOWN_CHOICE: &str = "unknown_choice";
pub const FALLBACK_TIE: &str = "tie";
pub const FALLBACK_BELOW_THRESHOLD: &str = "below_threshold";

const PROBABILITY_SUM_TOLERANCE: f64 = 1e-3;

/// Resolves `(agent name, evaluator name)` when the hook runs.
pub type EvaluatorLookup = Arc<dyn Fn(&str, &str) -> Option<Arc<dyn Evaluator>> + Send + Sync>;
/// Each agent's configured fallback route (`routing.default_agent`).
pub type DefaultAgent = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// Go `EvaluatorOption`s as a builder.
#[derive(Default, Clone)]
pub struct EvaluatorOptions {
    default_agent: Option<DefaultAgent>,
}

impl EvaluatorOptions {
    /// Go `WithRoutingDefaults`.
    pub fn with_routing_defaults(mut self, f: DefaultAgent) -> Self {
        self.default_agent = Some(f);
        self
    }
}

/// Go `NewEvaluatorFactory`. Register it under `evaluator`.
pub fn new_evaluator_factory(lookup: Option<EvaluatorLookup>, opts: EvaluatorOptions) -> HandlerFactory {
    Arc::new(move |_: &HandlerEnv, hook: &Hook| {
        if hook.evaluator.trim().is_empty() {
            bail!("evaluator hook requires a non-empty evaluator reference");
        }
        let Some(lookup) = lookup.clone() else {
            bail!("evaluator hook: no evaluator lookup configured");
        };
        if let Some(policy) = &hook.routing_policy {
            if hook.evaluator_policy.is_some() {
                bail!("evaluator hook: evaluator_policy and routing_policy are mutually exclusive");
            }
            RoutingPolicy::validate(Some(policy)).map_err(|e| anyhow!("evaluator hook: {e}"))?;
            return Ok(Box::new(RoutingEvaluatorHandler {
                name: hook.evaluator.clone(),
                lookup,
                default_agent: opts.default_agent.clone(),
                policy: policy.clone(),
            }) as Box<dyn Handler>);
        }
        EvaluatorPolicy::validate(hook.evaluator_policy.as_ref())
            .map_err(|e| anyhow!("evaluator hook: {e}"))?;
        Ok(Box::new(EvaluatorHandler {
            name: hook.evaluator.clone(),
            lookup,
            policy: hook.evaluator_policy.clone().unwrap_or_default(),
        }) as Box<dyn Handler>)
    })
}

struct EvaluatorHandler {
    name: String,
    lookup: EvaluatorLookup,
    policy: EvaluatorPolicy,
}

#[async_trait]
impl Handler for EvaluatorHandler {
    async fn run(&self, ctx: &Context, input: &[u8]) -> anyhow::Result<HandlerResult> {
        let input: Input = serde_json::from_slice(input).context("decode hook input")?;
        if input.hook_event_name != EventType::TOOL_GUARD {
            bail!("evaluator hooks are only supported on tool_guard");
        }
        let client = (self.lookup)(&input.agent_name, &self.name).ok_or_else(|| {
            anyhow!(
                "evaluator hook: unknown evaluator {:?} for agent {:?}",
                self.name,
                input.agent_name
            )
        })?;
        // Do not send session identifiers, history, or unrelated hook fields.
        let state = json!({
            "tool_name": input.tool_name,
            "tool_input": input.tool_input,
            "tool_category": input.tool_category,
        });
        let result = client
            .evaluate(ctx, state)
            .await
            .map_err(|e| anyhow!("evaluator {:?}: {e:#}", self.name))?;
        let (choice, probability) =
            evaluator_outcome(Some(&result)).map_err(|e| anyhow!("evaluator {:?}: {e}", self.name))?;

        let (decision, reason) = match self.policy.decisions.get(&choice) {
            Some(mapped) if probability >= self.policy.min_probability => {
                (mapped.clone(), "Evaluator policy matched the selected outcome.")
            }
            _ => (self.policy.fallback.clone(), "Evaluator policy fallback applied."),
        };
        let mut metadata = HashMap::from([
            ("evaluator".to_string(), self.name.clone()),
            ("evaluator_type".to_string(), result.r#type.clone()),
            ("evaluator_choice".to_string(), choice),
            ("evaluator_probability".to_string(), format_g(probability)),
        ]);
        if !result.model.is_empty() {
            metadata.insert("evaluator_model".into(), result.model.clone());
        }
        Ok(HandlerResult {
            output: Some(Output {
                hook_specific_output: Some(HookSpecificOutput {
                    hook_event_name: EventType::TOOL_GUARD,
                    permission_decision: Decision::new(decision),
                    permission_decision_reason: reason.into(),
                    metadata: Some(metadata),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        })
    }
}

/// Go `evaluatorOutcome`: the selected choice and its probability.
pub(crate) fn evaluator_outcome(result: Option<&EvaluatorResult>) -> Result<(String, f64), String> {
    let Some(result) = result else {
        return Err("missing evaluator result".into());
    };
    let (mut choice, mut probability) = match result.r#type.as_str() {
        "boolean" => (
            String::new(),
            result.probability.ok_or("missing boolean probability")?,
        ),
        "choice" => {
            if result.choice.trim().is_empty() {
                return Err("missing evaluator choice".into());
            }
            let p = *result
                .probabilities
                .get(&result.choice)
                .ok_or("missing selected choice probability")?;
            (result.choice.clone(), p)
        }
        _ => return Err("tool guards require a boolean or choice evaluator result".into()),
    };
    if probability.is_nan() || !(0.0..=1.0).contains(&probability) {
        return Err("invalid evaluator probability".into());
    }
    if result.r#type == "boolean" {
        choice = (probability >= 0.5).to_string();
        if probability < 0.5 {
            probability = 1.0 - probability;
        }
    }
    Ok((choice, probability))
}

/// Go `strconv.FormatFloat(f, 'g', -1, 64)`.
pub(crate) fn format_g(f: f64) -> String {
    let exp = if f == 0.0 { 0 } else { f.abs().log10().floor() as i32 };
    if f != 0.0 && !(-4..21).contains(&exp) {
        let s = format!("{f:e}");
        let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
        let e: i32 = e.parse().unwrap_or(0);
        return format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs());
    }
    format!("{f}")
}

struct RoutingEvaluatorHandler {
    name: String,
    lookup: EvaluatorLookup,
    default_agent: Option<DefaultAgent>,
    policy: RoutingPolicy,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct RouteDecision {
    pub(crate) agent: String,
    pub(crate) selected: String,
    pub(crate) probability: Option<f64>,
    pub(crate) fallback: &'static str,
}

#[async_trait]
impl Handler for RoutingEvaluatorHandler {
    async fn run(&self, ctx: &Context, input: &[u8]) -> anyhow::Result<HandlerResult> {
        let input: Input = serde_json::from_slice(input).context("decode hook input")?;
        if !event_contract(&input.hook_event_name).control {
            bail!("routing evaluator hooks are only supported on before_agent_run and after_agent_complete");
        }
        let default_agent = self
            .default_agent
            .as_ref()
            .map(|f| f(&input.agent_name))
            .unwrap_or_default();
        if default_agent.is_empty() {
            bail!(
                "evaluator hook: agent {:?} has no routing.default_agent",
                input.agent_name
            );
        }
        let client = (self.lookup)(&input.agent_name, &self.name).ok_or_else(|| {
            anyhow!(
                "evaluator hook: unknown evaluator {:?} for agent {:?}",
                self.name,
                input.agent_name
            )
        })?;
        let (result, failed) = match client.evaluate(ctx, assessment_state(&input)).await {
            Ok(r) => (Some(r), false),
            Err(e) => {
                // Only ordinary provider failures may fall back to the default route.
                if ctx.is_cancelled() || is_terminal(&e) {
                    bail!("evaluator {:?}: {e:#}", self.name);
                }
                tracing::debug!(evaluator = %self.name, error = %e, "Routing evaluator failed; using default route");
                (None, true)
            }
        };
        let mut decision = decide(&self.policy, result.as_ref(), failed);
        if !decision.fallback.is_empty() {
            decision.agent = default_agent;
            tracing::warn!(
                evaluator = %self.name, agent = %input.agent_name,
                default_agent = %decision.agent, reason = decision.fallback,
                "Routing evaluator fell back to the default agent"
            );
        }
        let metadata = routing_metadata(&self.name, &decision, result.as_ref());
        Ok(HandlerResult {
            output: Some(Output {
                hook_specific_output: Some(HookSpecificOutput {
                    hook_event_name: input.hook_event_name.clone(),
                    transition: Some(Transition {
                        action: TRANSITION_ACTION_ROUTE.into(),
                        agent: decision.agent,
                    }),
                    metadata: Some(metadata),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        })
    }
}

/// Go `assessmentState`: no IDs, system messages, or tool transcripts.
pub(crate) fn assessment_state(input: &Input) -> Value {
    let mut state = Map::new();
    state.insert("input".into(), Value::String(input.task_input.clone()));
    if !input.previous_output.is_empty() {
        state.insert("previous_output".into(), input.previous_output.clone().into());
    }
    if !input.output.is_empty() {
        state.insert("output".into(), input.output.clone().into());
    }
    if !input.conversation.is_empty() {
        state.insert(
            "conversation".into(),
            serde_json::to_value(&input.conversation).unwrap_or(Value::Null),
        );
    }
    Value::Object(state)
}

/// Go `decide`: validates the distribution against the policy.
pub(crate) fn decide(
    policy: &RoutingPolicy,
    result: Option<&EvaluatorResult>,
    failed: bool,
) -> RouteDecision {
    let fallback = |selected: &str, reason| RouteDecision {
        selected: selected.to_string(),
        fallback: reason,
        ..Default::default()
    };
    if failed {
        return fallback("", FALLBACK_EVALUATOR_FAILED);
    }
    let Some(result) = result.filter(|r| r.r#type == "choice") else {
        return fallback("", FALLBACK_INVALID_RESULT);
    };
    let sel = result.choice.as_str();
    if result.probabilities.len() != policy.routes.len() {
        return fallback(sel, FALLBACK_INVALID_RESULT);
    }
    let mut total = 0.0;
    for choice in policy.routes.keys() {
        match result.probabilities.get(choice) {
            Some(p) if p.is_finite() && (0.0..=1.0).contains(p) => total += p,
            _ => return fallback(sel, FALLBACK_INVALID_RESULT),
        }
    }
    if !probability_sum_within(total, PROBABILITY_SUM_TOLERANCE.max(result.probability_tolerance)) {
        return fallback(sel, FALLBACK_INVALID_RESULT);
    }
    let Some(target) = policy.routes.get(sel) else {
        return fallback(sel, FALLBACK_UNKNOWN_CHOICE);
    };
    let p = result.probabilities[sel];
    let mut d = RouteDecision {
        selected: sel.to_string(),
        probability: Some(p),
        ..Default::default()
    };
    if result
        .probabilities
        .iter()
        .any(|(c, other)| c != sel && *other >= p)
    {
        d.fallback = FALLBACK_TIE;
        return d;
    }
    if p < policy.min_probability {
        d.fallback = FALLBACK_BELOW_THRESHOLD;
        return d;
    }
    d.agent = target.clone();
    d
}

pub(crate) fn routing_metadata(
    name: &str,
    d: &RouteDecision,
    result: Option<&EvaluatorResult>,
) -> HashMap<String, String> {
    let mut m = HashMap::from([("evaluator".to_string(), name.to_string())]);
    if !d.selected.is_empty() {
        m.insert("evaluator_choice".into(), d.selected.clone());
    }
    if let Some(p) = d.probability {
        m.insert("evaluator_probability".into(), format_g(p));
    }
    if let Some(r) = result {
        if !r.r#type.is_empty() {
            m.insert("evaluator_type".into(), r.r#type.clone());
        }
        if !r.model.trim().is_empty() {
            m.insert("evaluator_model".into(), r.model.clone());
        }
    }
    if !d.fallback.is_empty() {
        m.insert("fallback_reason".into(), d.fallback.to_string());
    }
    m
}

