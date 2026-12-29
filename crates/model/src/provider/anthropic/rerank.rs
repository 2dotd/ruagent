//! Port of `Client.Rerank` (`anthropic/beta_client.go`): LLM-based reranking
//! through a streamed Beta request with a `{"scores": [...]}` JSON schema
//! (structured outputs). Streaming avoids the SDK's long-request timeout.

use async_trait::async_trait;
use ruagent_core::provider::{Document, RerankingProvider};
use ruagent_core::{Context, Error, Result};
use serde_json::{json, Map, Value};

use super::client::BETA_STRUCTURED_OUTPUTS;
use super::compaction::accumulate_stream;
use super::thinking::{apply_speed, rejects_sampling};
use super::wrap::wrap_anthropic_error;
use super::Client;
use crate::provider::{oaistream, providerutil};
use crate::rag::prompts::{build_rerank_documents_prompt, build_rerank_system_prompt};

const JSON_FORMAT_INSTRUCTION: &str = r#"You MUST respond using the provided JSON schema, where "scores" is an array of numbers (one per document, in order)."#;

/// Go: the default when no max_tokens is configured, safe for every model.
const RERANK_MAX_TOKENS: i64 = 8192;

impl Client {
    /// The rerank request body and betas (Go `params` in `Rerank`).
    pub(crate) fn build_rerank_request(
        &self,
        query: &str,
        documents: &[Document],
        criteria: &str,
    ) -> (Map<String, Value>, Vec<String>) {
        let c = &self.cfg.model_config;
        let system = build_rerank_system_prompt(
            documents,
            criteria,
            &c.provider_opts,
            JSON_FORMAT_INSTRUCTION,
        );
        let user = build_rerank_documents_prompt(query, documents);
        let max_tokens = match self.cfg.model_options.max_tokens() {
            0 => RERANK_MAX_TOKENS,
            n => n,
        };
        let mut body = Map::new();
        body.insert("model".into(), json!(c.model));
        body.insert("max_tokens".into(), json!(max_tokens));
        // Go sends both prompts as text blocks of one user message.
        body.insert(
            "messages".into(),
            json!([{"role": "user", "content": [
                {"type": "text", "text": system},
                {"type": "text", "text": user},
            ]}]),
        );
        body.insert(
            "output_config".into(),
            json!({"format": {"type": "json_schema", "schema": {
                "type": "object",
                "properties": {"scores": {"type": "array", "items": {"type": "number"}}},
                "required": ["scores"],
                "additionalProperties": false,
            }}}),
        );
        if !rejects_sampling(&c.model) {
            // Deterministic scoring unless the model config sets a temperature.
            body.insert("temperature".into(), json!(c.temperature.unwrap_or(0.0)));
            if let Some(p) = c.top_p {
                body.insert("top_p".into(), json!(p));
            }
            if let Some(k) = providerutil::get_provider_opt_int64(&c.provider_opts, "top_k") {
                body.insert("top_k".into(), json!(k));
            }
        }
        body.insert("stream".into(), json!(true));
        let mut betas = vec![BETA_STRUCTURED_OUTPUTS.to_owned()];
        apply_speed(&mut body, &mut betas, &c.provider_opts);
        (body, betas)
    }
}

/// Go `extractAnthropicStructuredOutputJSON` over the accumulated message
/// (Go's accumulator folds every text delta into one text block).
fn structured_output_json(content: &[Value]) -> Result<String> {
    let text: String = content
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect();
    if text.trim().is_empty() {
        return Err(Error::Provider(
            "no structured JSON text found in Anthropic BetaMessage content".into(),
        ));
    }
    Ok(text)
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
            tracing::debug!(model = %model, num_documents = 0, "Anthropic reranking request");
            return Ok(Vec::new());
        }
        tracing::debug!(
            model = %model,
            query_length = query.len(),
            num_documents = documents.len(),
            has_criteria = !criteria.is_empty(),
            "Anthropic reranking request"
        );
        let (body, betas) = self.build_rerank_request(query, documents, criteria);
        let req = self.post("v1/messages", &Value::Object(body), &betas, true)?;
        let url = req.url().to_string();
        // Status errors keep their type for retry/backoff (as in the OpenAI
        // port); Go wraps every failure as "anthropic rerank request failed".
        let resp = match self.send(ctx, req).await? {
            Ok(resp) => resp,
            Err((err, retry_after)) => {
                return Err(wrap_anthropic_error(err, retry_after.as_deref()));
            }
        };
        let (response, _) =
            accumulate_stream(oaistream::events_from_response(resp), &url, "rerank")
                .await
                .map_err(|e| {
                    tracing::error!(error = %e, "Anthropic rerank streaming request failed");
                    Error::Provider(format!("anthropic rerank request failed: {e}"))
                })?;
        let raw = structured_output_json(&response.content)?;
        let scores = providerutil::parse_rerank_scores(&raw, documents.len()).map_err(|e| {
            tracing::error!(error = %e, "Failed to parse Anthropic rerank scores");
            Error::Provider(e)
        })?;
        tracing::debug!(model = %model, num_scores = scores.len(), "Anthropic reranking complete");
        Ok(scores)
    }
}

#[cfg(test)]
mod tests;
