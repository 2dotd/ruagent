//! Port of `pkg/evaluation/judge_llm.go`.

use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt;
use ruagent_config::latest::StructuredOutput;
use ruagent_core::chat::Message;
use ruagent_core::provider::Provider;
use ruagent_core::Context;
use serde::Deserialize;
use serde_json::json;

use super::error::{Error, Result};
use super::judge::{JudgeBackend, Judgment};

/// Rubric-driven, chain-of-thought prompt with anti-bias rules.
fn relevance_prompt(response: &str, criterion: &str) -> String {
    format!(
        r#"You are a strict evaluation judge grading an AI agent's output against a specific criterion.

Your task:
1. Read the response carefully.
2. Read the criterion.
3. Think step-by-step (chain of thought) about whether the response satisfies the criterion.
4. Produce your verdict.

Rubric:
- "pass": The response clearly and fully satisfies the criterion.
- "fail": The response does not satisfy the criterion, or only partially satisfies it.

Anti-bias rules:
- Evaluate ONLY the criterion given. Do not reward or penalize unrelated qualities.
- Ignore response length, politeness, or formatting unless the criterion explicitly requires them.
- Do not give credit for effort or partial answers — the criterion is binary.
- Evaluate the substance, not the style.

Response to evaluate:
<response>
{response}
</response>

Criterion to check:
<criteria>
{criterion}
</criteria>

Think step-by-step, then respond with your judgment."#
    )
}

/// Go `judgeResponseSchema`: structured output for the judge model.
pub(crate) fn judge_response_schema() -> StructuredOutput {
    let schema = json!({
        "type": "object",
        "properties": {
            "result": {
                "type": "string",
                "enum": ["pass", "fail"],
                "description": "Whether the response satisfies the criterion",
            },
            "reason": {
                "type": "string",
                "description": "Brief explanation of why the criterion passed or failed",
            },
        },
        "required": ["result", "reason"],
        "additionalProperties": false,
    });
    let serde_json::Value::Object(schema) = schema else {
        unreachable!("schema literal is an object")
    };
    StructuredOutput {
        name: "judge_response".into(),
        description: "Evaluation result for a relevance criterion".into(),
        schema: schema.into_iter().collect(),
        strict: true,
        ..Default::default()
    }
}

/// Go `llmJudge`.
pub(crate) struct LlmJudge {
    model: Arc<dyn Provider>,
}

impl LlmJudge {
    pub(crate) fn new(model: Arc<dyn Provider>) -> Self {
        Self { model }
    }
}

#[async_trait]
impl JudgeBackend for LlmJudge {
    async fn check(&self, ctx: &Context, response: &str, criterion: &str) -> Result<Judgment> {
        let messages = [Message::user(relevance_prompt(response, criterion))];
        let mut stream = self
            .model
            .create_chat_completion_stream(ctx, &messages, &[])
            .await
            .map_err(|e| Error::from(e).wrap("creating chat completion"))?;
        let mut full = String::new();
        while let Some(resp) = stream.next().await {
            let resp = resp.map_err(|e| Error::from(e).wrap("streaming judge response"))?;
            for choice in &resp.choices {
                full.push_str(&choice.delta.content);
            }
        }
        match parse_judge_response(&full) {
            Ok((passed, reason)) => {
                tracing::debug!(criterion, passed, reason = %reason, "Judge response parsed successfully");
                Ok(Judgment {
                    passed,
                    reason,
                    probability: None,
                })
            }
            Err(e) => {
                tracing::warn!(criterion, raw_response = %full, error = %e, "Failed to parse judge response");
                Err(e.wrap(format!("parsing judge response (length={})", full.len())))
            }
        }
    }

    fn kind(&self) -> &'static str {
        "llm"
    }
}

#[derive(Deserialize)]
struct JudgeResponse {
    #[serde(default)]
    result: String,
    #[serde(default)]
    reason: String,
}

/// Go `parseJudgeResponse`: (passed, reason) from the judge's JSON answer.
pub(crate) fn parse_judge_response(text: &str) -> Result<(bool, String)> {
    let text = text.trim();
    let resp: JudgeResponse =
        serde_json::from_str(text).map_err(|e| Error::from(e).wrap("invalid JSON"))?;
    if resp.result.is_empty() {
        tracing::warn!(raw_response = text, reason_field = %resp.reason, "Judge response has empty result field");
    }
    Ok((resp.result.eq_ignore_ascii_case("pass"), resp.reason))
}
