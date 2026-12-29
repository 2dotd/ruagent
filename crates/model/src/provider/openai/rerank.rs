//! Port of `Client.Rerank` (`pkg/model/provider/openai/client.go`): LLM-based
//! reranking through a non-streaming Chat Completions request with a strict
//! `{"scores": [...]}` JSON schema.

use async_trait::async_trait;
use ruagent_core::provider::{Document, RerankingProvider};
use ruagent_core::{Context, Error, Result};
use serde_json::{json, Map, Value};

use super::client::{apply_chat_provider_opts, service_tier, Client};
use crate::provider::providerutil::parse_rerank_scores;
use crate::rag::prompts::{build_rerank_documents_prompt, build_rerank_system_prompt};

const JSON_FORMAT_INSTRUCTION: &str =
    "You MUST respond with ONLY valid JSON in this exact format and nothing else:\n\
{\"scores\":[s0,s1,...,sN]} where there is exactly one numeric score per document in order.";

impl Client {
    /// The rerank request body (Go `params` in `Rerank`).
    pub(crate) fn build_rerank_request(
        &self,
        query: &str,
        documents: &[Document],
        criteria: &str,
    ) -> Result<Value> {
        let c = &self.cfg.model_config;
        let mut body = Map::new();
        body.insert("model".into(), json!(c.model));
        let tier = service_tier(&c.provider_opts);
        if !tier.is_empty() {
            body.insert("service_tier".into(), json!(tier));
        }
        body.insert(
            "messages".into(),
            json!([
                {"role": "system", "content": build_rerank_system_prompt(
                    documents, criteria, &c.provider_opts, JSON_FORMAT_INSTRUCTION)},
                {"role": "user", "content": build_rerank_documents_prompt(query, documents)},
            ]),
        );
        // Deterministic scoring unless the model config sets a temperature.
        body.insert("temperature".into(), json!(c.temperature.unwrap_or(0.0)));
        for (k, v) in [
            ("top_p", c.top_p),
            ("frequency_penalty", c.frequency_penalty),
            ("presence_penalty", c.presence_penalty),
        ] {
            if let Some(v) = v {
                body.insert(k.into(), json!(v));
            }
        }
        // No max_tokens: newer models reject it on chat.completions and the
        // reply is a small JSON object.
        body.insert(
            "response_format".into(),
            json!({
                "type": "json_schema",
                "json_schema": {
                    "name": "rerank_scores",
                    "description": "Relevance scores for each document, in input order.",
                    "schema": {
                        "type": "object",
                        "properties": {
                            "scores": {"type": "array", "items": {"type": "number"}}
                        },
                        "required": ["scores"],
                        "additionalProperties": false
                    },
                    "strict": false
                }
            }),
        );
        apply_chat_provider_opts(&mut body, &c.provider_opts)?;
        Ok(Value::Object(body))
    }
}

/// Go `extractOpenAIContentAsString`: a string content, or the concatenated
/// text parts of an array content.
fn extract_content(message: &Value) -> Result<String> {
    match message.get("content") {
        None | Some(Value::Null) => Err(Error::Provider("openai message has no content".into())),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(Value::Array(parts)) => Ok(parts
            .iter()
            .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect()),
        Some(other) => Err(Error::Provider(format!(
            "unsupported OpenAI content JSON type {}",
            match other {
                Value::Bool(_) => "bool",
                Value::Number(_) => "float64",
                _ => "map[string]interface {}",
            }
        ))),
    }
}

#[async_trait]
impl RerankingProvider for Client {
    async fn rerank(
        &self,
        ctx: &Context,
        query: &str,
        documents: &[Document],
        criteria: &str,
    ) -> Result<Vec<f64>> {
        let model = &self.cfg.model_config.model;
        if documents.is_empty() {
            tracing::debug!(model = %model, num_documents = 0, "OpenAI reranking request");
            return Ok(Vec::new());
        }
        tracing::debug!(
            model = %model,
            query_length = query.len(),
            num_documents = documents.len(),
            has_criteria = !criteria.is_empty(),
            "OpenAI reranking request"
        );

        let body = self.build_rerank_request(query, documents, criteria)?;
        let req = self.build_json_post("chat/completions", &body)?;
        // Status errors keep their type (retry/backoff gates read it), as for
        // embeddings; Go wraps them as "openai rerank request failed: %w".
        let resp = self.send(ctx, req).await.inspect_err(|error| {
            tracing::error!(%error, "OpenAI rerank request failed");
        })?;
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| Error::Provider(format!("openai rerank request failed: {e}")))?;
        let parsed: Value = serde_json::from_slice(&bytes)
            .map_err(|e| Error::Provider(format!("openai rerank request failed: {e}")))?;
        let message = parsed
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| choice.get("message"))
            .ok_or_else(|| Error::Provider("openai rerank response contained no choices".into()))?;
        let raw = extract_content(message).inspect_err(|error| {
            tracing::error!(%error, "Failed to extract OpenAI rerank content");
        })?;
        let scores = parse_rerank_scores(&raw, documents.len()).map_err(|e| {
            tracing::error!(error = %e, "Failed to parse OpenAI rerank scores");
            Error::Provider(e)
        })?;
        tracing::debug!(model = %model, num_scores = scores.len(), "OpenAI reranking complete");
        Ok(scores)
    }
}

#[cfg(test)]
#[path = "rerank_tests.rs"]
mod tests;
