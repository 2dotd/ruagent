//! Port of `pkg/evaluator/provider/typesafe.go`: the TypeSafe SystemOne
//! question/answer shapes and the shared answer validation.

use std::collections::BTreeMap;

use anyhow::{anyhow, Error};
use ruagent_core::Context;
use ruagent_platform::evaluator::{
    probability_sum_within, Evaluator, EvaluatorResult, UsageRecord,
};
use serde::{Deserialize, Serialize};
use serde_json::{value::RawValue, Value};

use super::client::{EvaluatorClient, Payloads};
use super::ROUNDING_TOLERANCE;

/// Go `assessment` (typesafe.go:30): the resolved question semantics shared
/// by every backend.
#[derive(Debug, Clone)]
pub struct Assessment {
    pub result_type: String,
    pub question_type: String,
    pub probability_keys: Vec<String>,
    pub sum_tolerance: f64,
}

/// Go `typesafe` (typesafe.go:22): TypeSafe SystemOne Decisions client.
pub(crate) struct Typesafe {
    pub(super) client: EvaluatorClient,
    pub(super) assessment: Assessment,
    pub(super) question: Vec<u8>,
}

/// Go `typesafeAnswer` (typesafe.go:56).
#[derive(Debug, Deserialize)]
pub(crate) struct TypesafeAnswer {
    #[serde(default, rename = "type")]
    pub(crate) r#type: String,
    #[serde(default)]
    pub(crate) noul: Option<f64>,
    #[serde(default)]
    pub(crate) choice: Option<String>,
    #[serde(default)]
    pub(crate) score: Option<f64>,
    #[serde(default)]
    pub(crate) probabilities: Option<BTreeMap<String, Option<f64>>>,
    #[serde(default)]
    pub(crate) confidence: Option<f64>,
}

#[async_trait::async_trait]
impl Evaluator for Typesafe {
    async fn evaluate(&self, ctx: &Context, state: Value) -> anyhow::Result<EvaluatorResult> {
        self.client.evaluate(ctx, state, self).await
    }
}

impl Payloads for Typesafe {
    /// Go `typesafe.payload` (typesafe.go:71).
    fn payload(&self, raw_state: &[u8]) -> Result<Vec<u8>, Error> {
        #[derive(Serialize)]
        struct Request<'a> {
            model: &'a str,
            state: &'a RawValue,
            questions: BTreeMap<&'a str, &'a RawValue>,
        }
        let state: Box<RawValue> = serde_json::from_slice(raw_state)?;
        let question: Box<RawValue> = serde_json::from_slice(&self.question)?;
        let mut questions: BTreeMap<&str, &RawValue> = BTreeMap::new();
        questions.insert("evaluation", &question);
        serde_json::to_vec(&Request {
            model: &self.client.model,
            state: &state,
            questions,
        })
        .map_err(Error::from)
    }

    /// Go `typesafe.result` (typesafe.go:79).
    fn result(
        &self,
        raw_answers: Option<&RawValue>,
        record: &UsageRecord,
    ) -> Result<EvaluatorResult, Error> {
        // Go: `len(rawAnswers) != 0` gates the unmarshal; a JSON null
        // decodes to the nil map, i.e. the missing-answer error.
        let answers: BTreeMap<String, Option<TypesafeAnswer>> = match raw_answers {
            None => BTreeMap::new(),
            Some(raw) => {
                serde_json::from_str::<Option<BTreeMap<String, Option<TypesafeAnswer>>>>(raw.get())
                    .map_err(|_| anyhow!("invalid evaluator response JSON"))?
                    .unwrap_or_default()
            }
        };
        let Some(answer) = answers.get("evaluation").and_then(|a| a.as_ref()) else {
            return Err(anyhow!(
                "evaluator response is missing the evaluation answer"
            ));
        };
        self.assessment.answer_result(answer, record)
    }
}

impl Assessment {
    /// Go `assessment.answerResult` (typesafe.go:95), shared by the
    /// TypeSafe and OpenAI/Google backends after answer normalization.
    pub(crate) fn answer_result(
        &self,
        answer: &TypesafeAnswer,
        record: &UsageRecord,
    ) -> Result<EvaluatorResult, Error> {
        if answer.r#type != self.question_type {
            return Err(anyhow!("evaluator answer type does not match the question"));
        }
        if answer.confidence.is_some() && !valid_probability(answer.confidence) {
            return Err(anyhow!("evaluator answer has invalid confidence"));
        }
        let mut result = EvaluatorResult {
            r#type: self.result_type.clone(),
            model: record.model.clone(),
            confidence: answer.confidence,
            cost: record.cost,
            ..Default::default()
        };
        if let Some(usage) = record.usage {
            result.usage = usage;
        }

        if self.result_type == "boolean" {
            if !valid_probability(answer.noul) {
                return Err(anyhow!(
                    "evaluator answer has missing or invalid probability"
                ));
            }
            result.probability = answer.noul;
            return Ok(result);
        }

        let probabilities = self.probabilities(answer.probabilities.as_ref())?;
        result.probabilities = probabilities.clone();
        result.probability_tolerance = self.sum_tolerance;
        match self.result_type.as_str() {
            "choice" => {
                let Some(choice) = answer.choice.as_ref() else {
                    return Err(anyhow!("evaluator answer is missing the choice"));
                };
                let Some(&selected) = probabilities.get(choice) else {
                    return Err(anyhow!("evaluator answer contains an unknown choice"));
                };
                if probabilities.values().any(|p| *p > selected) {
                    return Err(anyhow!(
                        "evaluator choice is not a highest-probability option"
                    ));
                }
                result.choice = choice.clone();
            }
            "score" => {
                let Some(score) = answer.score else {
                    return Err(anyhow!("evaluator answer has missing or invalid score"));
                };
                let tolerance = ROUNDING_TOLERANCE;
                let max = self.probability_keys.len() as f64 - 1.0 + tolerance;
                if score.is_nan() || score.is_infinite() || score < -tolerance || score > max {
                    return Err(anyhow!("evaluator answer has missing or invalid score"));
                }
                result.score = Some(score);
            }
            _ => {}
        }
        Ok(result)
    }

    /// Go `assessment.probabilities` (typesafe.go:153).
    fn probabilities(
        &self,
        values: Option<&BTreeMap<String, Option<f64>>>,
    ) -> Result<BTreeMap<String, f64>, Error> {
        let empty = BTreeMap::new();
        let values = values.unwrap_or(&empty);
        if values.len() != self.probability_keys.len() {
            return Err(anyhow!(
                "evaluator answer probability keys do not match the criteria"
            ));
        }
        let mut probabilities = BTreeMap::new();
        let mut sum = 0.0;
        for key in &self.probability_keys {
            let probability = values.get(key).and_then(|v| *v);
            if !valid_probability(probability) {
                return Err(anyhow!(
                    "evaluator answer has missing or invalid probabilities"
                ));
            }
            sum += probability.unwrap_or_default();
            probabilities.insert(key.clone(), probability.unwrap_or_default());
        }
        if !probability_sum_within(sum, self.sum_tolerance) {
            return Err(anyhow!("evaluator answer probabilities do not sum to one"));
        }
        Ok(probabilities)
    }
}

/// Go `validProbability` (typesafe.go:173).
pub(crate) fn valid_probability(value: Option<f64>) -> bool {
    // Range contains excludes NaN, matching Go's `v >= 0 && v <= 1`.
    value.is_some_and(|v| (0.0..=1.0).contains(&v))
}
