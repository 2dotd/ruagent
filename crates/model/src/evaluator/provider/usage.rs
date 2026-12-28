//! Port of `pkg/evaluator/provider/usage.go`: token-usage decoding per
//! provider dialect and the cost estimate.

use anyhow::{anyhow, Error};
use ruagent_platform::evaluator::Usage;
use serde::Deserialize;
use serde_json::Value;

use super::client::EvaluatorClient;

/// Go `reportedUsage` (usage.go:12): the TypeSafe dialect, shared by the
/// other two after normalization.
pub(super) fn reported_usage(raw: Option<&Value>) -> Result<Option<Usage>, Error> {
    let Some(raw) = raw.filter(|v| !v.is_null()) else {
        // Go distinguishes an absent RawMessage (len 0) from `"usage": null`
        // only to reject neither; both yield no usage.
        return Ok(None);
    };
    // Go unmarshals into a struct, so any non-object is a decode error.
    // serde's struct visitor would happily consume `[]` as an empty field
    // sequence (every field is `#[serde(default)]`), so reject it up front.
    let Value::Object(_) = raw else {
        return Err(anyhow!("evaluator response has invalid token usage"));
    };
    #[derive(Deserialize)]
    struct Shape {
        #[serde(default)]
        input_tokens: Option<i64>,
        #[serde(default)]
        output_tokens: Option<i64>,
    }
    let usage: Shape = serde_json::from_value(raw.clone())
        .map_err(|_| anyhow!("evaluator response has invalid token usage"))?;
    if usage.input_tokens.is_some_and(|v| v < 0) || usage.output_tokens.is_some_and(|v| v < 0) {
        return Err(anyhow!("evaluator response has invalid token usage"));
    }
    let (Some(input), Some(output)) = (usage.input_tokens, usage.output_tokens) else {
        return Ok(None);
    };
    if input > i64::MAX - output {
        return Err(anyhow!("evaluator response has invalid token usage"));
    }
    Ok(Some(Usage {
        input_tokens: input,
        output_tokens: output,
    }))
}

/// Go `reportedOpenAIUsage` (usage.go:40): Decisions can report only input
/// tokens; absent output means zero.
pub(super) fn reported_openai_usage(raw: Option<&Value>) -> Result<Option<Usage>, Error> {
    let Some(raw) = raw.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    // Go unmarshals into map[string]json.RawMessage: a non-object (other
    // than null) is a decode error.
    let Value::Object(fields) = raw else {
        return Err(anyhow!("evaluator response has invalid token usage"));
    };
    let mut fields = fields.clone();
    fields
        .entry("output_tokens".to_string())
        .or_insert_with(|| Value::from(0));
    reported_usage(Some(&Value::Object(fields)))
}

/// Go `reportedGoogleUsage` (usage.go:66): Gemini reports total input,
/// output and thought tokens; output and thought sum into the output count.
pub(super) fn reported_google_usage(raw: Option<&Value>) -> Result<Option<Usage>, Error> {
    let Some(raw) = raw.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    // Go unmarshals into a struct: a non-object (other than null) is a
    // decode error, and serde would otherwise read `[]` as an empty
    // field sequence.
    let Value::Object(_) = raw else {
        return Err(anyhow!("evaluator response has invalid token usage"));
    };
    #[derive(Deserialize)]
    struct Shape {
        #[serde(default)]
        total_input_tokens: Option<i64>,
        #[serde(default)]
        total_output_tokens: i64,
        #[serde(default)]
        total_thought_tokens: i64,
    }
    let usage: Shape = serde_json::from_value(raw.clone())
        .map_err(|_| anyhow!("evaluator response has invalid token usage"))?;
    if usage.total_output_tokens < 0
        || usage.total_thought_tokens < 0
        || usage.total_output_tokens > i64::MAX - usage.total_thought_tokens
    {
        return Err(anyhow!("evaluator response has invalid token usage"));
    }
    let Some(input) = usage.total_input_tokens else {
        return Ok(None);
    };
    let accounted = usage.total_output_tokens + usage.total_thought_tokens;
    if input < 0 || input > i64::MAX - accounted {
        return Err(anyhow!("evaluator response has invalid token usage"));
    }
    Ok(Some(Usage {
        input_tokens: input,
        output_tokens: accounted,
    }))
}

impl EvaluatorClient {
    /// Go `estimateCost` (usage.go:87): the configured price card, else the
    /// provider's documented Decisions pricing when the endpoint is the
    /// official one.
    pub(super) fn estimate_cost(&self, model: &str, usage: Option<&Usage>) -> Option<f64> {
        let usage = usage?;
        let mut price = self.cost.clone();
        if price.is_none()
            && self.official_pricing
            && self.provider == "typesafe"
            && model == "jev-1.13.0"
        {
            // https://docs.typesafe.ai/models: input $0.042/Mtok, output free.
            price = Some(ruagent_config::latest::CostConfig {
                input: 0.042,
                ..Default::default()
            });
        }
        if price.is_none()
            && self.official_pricing
            && self.provider == "openai"
            && model == "gpt-6-luna"
        {
            // Decisions pricing is independent of the chat model rate card.
            price = Some(ruagent_config::latest::CostConfig {
                input: 0.10,
                ..Default::default()
            });
        }
        if price.is_none()
            && self.official_pricing
            && self.provider == "google"
            && model == "gemini-decision-1"
        {
            // https://aistudio.google.com/docs/pricing: input $0.10/Mtok, output not applicable.
            price = Some(ruagent_config::latest::CostConfig {
                input: 0.10,
                ..Default::default()
            });
        }
        let price = price?;
        let cost = usage.input_tokens as f64 / 1e6 * price.input
            + usage.output_tokens as f64 / 1e6 * price.output;
        if cost.is_nan() || cost.is_infinite() {
            return None;
        }
        Some(cost)
    }
}
