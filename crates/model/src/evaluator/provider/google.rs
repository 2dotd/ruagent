//! Port of `pkg/evaluator/provider/google.go`: the Gemini Decisions API —
//! TypeSafe's question and answer shapes with a text input.

use std::collections::BTreeMap;

use anyhow::Error;
use ruagent_core::Context;
use ruagent_platform::evaluator::{Evaluator, EvaluatorResult, UsageRecord};
use serde::Serialize;
use serde_json::{value::RawValue, Value};

use super::client::Payloads;
use super::openai::text_input;
use super::typesafe::Typesafe;

/// Go `google` (google.go:10): wraps the TypeSafe backend, overriding only
/// the request payload.
pub(crate) struct Google {
    pub typesafe: Typesafe,
}

#[async_trait::async_trait]
impl Evaluator for Google {
    async fn evaluate(&self, ctx: &Context, state: Value) -> anyhow::Result<EvaluatorResult> {
        self.typesafe.client.evaluate(ctx, state, self).await
    }
}

impl Payloads for Google {
    /// Go `google.payload` (google.go:17).
    fn payload(&self, raw_state: &[u8]) -> Result<Vec<u8>, Error> {
        #[derive(Serialize)]
        struct Request<'a> {
            model: &'a str,
            input: &'a str,
            questions: BTreeMap<&'a str, &'a RawValue>,
        }
        let input = text_input(raw_state)?;
        let question: Box<RawValue> = serde_json::from_slice(&self.typesafe.question)?;
        let mut questions: BTreeMap<&str, &RawValue> = BTreeMap::new();
        questions.insert("evaluation", &question);
        serde_json::to_vec(&Request {
            model: &self.typesafe.client.model,
            input: &input,
            questions,
        })
        .map_err(Error::from)
    }

    /// Go `google.result` embeds `typesafe.result` unchanged.
    fn result(
        &self,
        raw_answers: Option<&RawValue>,
        record: &UsageRecord,
    ) -> Result<EvaluatorResult, Error> {
        self.typesafe.result(raw_answers, record)
    }
}
