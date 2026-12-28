//! Port of `pkg/evaluator/provider/openai.go`: the OpenAI Decisions API —
//! a list-shaped questions payload with text input and normalized answers.

use std::collections::BTreeMap;

use anyhow::{anyhow, Error};
use ruagent_config::latest::EvaluatorConfig;
use ruagent_core::Context;
use ruagent_platform::evaluator::{Evaluator, EvaluatorResult, UsageRecord};
use serde::{Deserialize, Serialize};
use serde_json::{value::RawValue, Value};

use super::client::{EvaluatorClient, Payloads};
use super::typesafe::{Assessment, TypesafeAnswer};

/// Go `openAI` (openai.go:16).
pub(crate) struct OpenAI {
    pub(super) client: EvaluatorClient,
    pub(super) assessment: Assessment,
    pub(super) question: Vec<u8>,
}

/// Go `newOpenAI` (openai.go:52).
pub(crate) fn new_openai(
    connection: EvaluatorClient,
    assessment: Assessment,
    cfg: &EvaluatorConfig,
) -> Result<OpenAI, Error> {
    #[derive(Serialize)]
    struct Choice {
        value: String,
        description: String,
    }
    #[derive(Serialize)]
    struct Level {
        label: String,
        description: String,
    }
    #[derive(Serialize)]
    struct Question<'a> {
        #[serde(rename = "type")]
        r#type: &'a str,
        name: &'a str,
        instructions: &'a str,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        choices: Vec<Choice>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        levels: Vec<Level>,
    }
    let mut question = Question {
        r#type: &cfg.r#type,
        name: "evaluation",
        instructions: &cfg.instructions,
        choices: Vec::new(),
        levels: Vec::new(),
    };
    match cfg.r#type.as_str() {
        "boolean" => question.r#type = "predicate",
        "choice" => {
            // result.probabilityKeys are the sorted choice keys.
            question.choices = assessment
                .probability_keys
                .iter()
                .map(|key| Choice {
                    value: key.clone(),
                    description: cfg.choices.get(key).cloned().unwrap_or_default(),
                })
                .collect();
        }
        "score" => {
            question.levels = cfg
                .levels
                .iter()
                .enumerate()
                .map(|(i, description)| Level {
                    label: i.to_string(),
                    description: description.clone(),
                })
                .collect();
        }
        _ => {}
    }
    let encoded =
        serde_json::to_vec(&question).map_err(|_| anyhow!("invalid evaluator question"))?;
    Ok(OpenAI {
        client: connection,
        assessment,
        question: encoded,
    })
}

/// Go `openAIAnswer` (openai.go:31).
#[derive(Deserialize)]
struct OpenAIAnswer {
    #[serde(default, rename = "type")]
    r#type: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    probability: Option<f64>,
    #[serde(default)]
    choice: Option<String>,
    #[serde(default)]
    score: Option<f64>,
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    probabilities: Vec<Probability>,
}

/// Decoded `answers` array: JSON null decodes to the empty slice.
type OpenAIAnswers = Option<Vec<Option<OpenAIAnswer>>>;

#[derive(Deserialize)]
struct Probability {
    #[serde(default)]
    value: Value,
    #[serde(default)]
    probability: Option<f64>,
}

#[async_trait::async_trait]
impl Evaluator for OpenAI {
    async fn evaluate(&self, ctx: &Context, state: Value) -> anyhow::Result<EvaluatorResult> {
        self.client.evaluate(ctx, state, self).await
    }
}

/// Go `textInput` (openai.go:65): renders state as Decisions text input:
/// strings verbatim, objects and arrays as JSON.
pub(crate) fn text_input(raw_state: &[u8]) -> Result<String, Error> {
    let mut input = String::from_utf8_lossy(raw_state).into_owned();
    if raw_state.first() == Some(&b'"') {
        input = serde_json::from_slice(raw_state)?;
    }
    Ok(input)
}

impl Payloads for OpenAI {
    /// Go `openAI.payload` (openai.go:74).
    fn payload(&self, raw_state: &[u8]) -> Result<Vec<u8>, Error> {
        #[derive(Serialize)]
        struct Request<'a> {
            model: &'a str,
            input: &'a str,
            questions: Vec<&'a RawValue>,
        }
        // Consumers supply arbitrary JSON state, not native Decisions messages.
        let input = text_input(raw_state)?;
        let question: Box<RawValue> = serde_json::from_slice(&self.question)?;
        serde_json::to_vec(&Request {
            model: &self.client.model,
            input: &input,
            questions: vec![&question],
        })
        .map_err(Error::from)
    }

    /// Go `openAI.result` (openai.go:99).
    fn result(
        &self,
        raw_answers: Option<&RawValue>,
        record: &UsageRecord,
    ) -> Result<EvaluatorResult, Error> {
        // Go unmarshals unconditionally: an absent answers field (nil
        // RawMessage) is a decode error; JSON null is the empty slice.
        // Deviation: serde's Option collapses null into the absent case, so
        // both report the decode error (Go: null reports missing-answer);
        // no Go test distinguishes them.
        let answers: Vec<Option<OpenAIAnswer>> = match raw_answers {
            None => return Err(anyhow!("invalid evaluator response JSON")),
            Some(raw) => serde_json::from_str::<OpenAIAnswers>(raw.get())
                .map_err(|_| anyhow!("invalid evaluator response JSON"))?
                .unwrap_or_default(),
        };
        let Some(answer) = answers.first().and_then(|a| a.as_ref()) else {
            // len != 1, a null element, or a name mismatch all report the
            // same missing-answer error in Go.
            return Err(anyhow!(
                "evaluator response is missing the evaluation answer"
            ));
        };
        if answers.len() != 1 || answer.name != "evaluation" {
            return Err(anyhow!(
                "evaluator response is missing the evaluation answer"
            ));
        }
        let mut kind = answer.r#type.clone();
        if self.assessment.result_type == "boolean" {
            if kind != "predicate" {
                return Err(anyhow!("evaluator answer type does not match the question"));
            }
            kind = "noul".into();
        }
        let mut normalized = TypesafeAnswer {
            r#type: kind.clone(),
            noul: answer.probability,
            choice: answer.choice.clone(),
            score: answer.score,
            probabilities: None,
            confidence: answer.confidence,
        };
        if kind != self.assessment.question_type {
            return Err(anyhow!("evaluator answer type does not match the question"));
        }
        if self.assessment.result_type != "boolean" {
            let mut probabilities = BTreeMap::new();
            for probability in &answer.probabilities {
                let key = if self.assessment.result_type == "score" {
                    match probability.value.as_i64() {
                        Some(index) => index.to_string(),
                        None => {
                            return Err(anyhow!("evaluator answer has invalid level indices"));
                        }
                    }
                } else {
                    match probability.value.as_str() {
                        Some(value) => value.to_string(),
                        None => {
                            return Err(anyhow!("evaluator answer has invalid choice values"));
                        }
                    }
                };
                if probabilities.contains_key(&key) {
                    return Err(anyhow!("evaluator answer has duplicate probabilities"));
                }
                probabilities.insert(key, probability.probability);
            }
            normalized.probabilities = Some(probabilities);
        }
        self.assessment.answer_result(&normalized, record)
    }
}
