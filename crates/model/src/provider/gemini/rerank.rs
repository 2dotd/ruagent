//! Gemini structured-output reranking (`client.go` Rerank slice).

use ruagent_core::provider::{Document, RerankingProvider};
use ruagent_core::{Context, Error, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use super::client::Client;
use super::input::Conversation;
use super::request::{generation_config, new_interaction};
use super::thinking::{apply_lowest_thinking, supports_thinking};

const JSON_FORMAT_INSTRUCTION: &str =
    "Return a JSON object with a \"scores\" array containing one number per document, in order.";

fn documents_prompt(query: &str, documents: &[Document]) -> String {
    let mut prompt = format!("Query:\n{query}\n\nDocuments:\n");
    for (index, document) in documents.iter().enumerate() {
        prompt.push_str(&format!("[{index}]"));
        let mut metadata = Vec::new();
        if !document.source_path.is_empty() {
            metadata.push(format!("source: {}", document.source_path));
        }
        metadata.extend(
            document
                .metadata
                .iter()
                .map(|(key, value)| format!("{key}: {value}")),
        );
        if !metadata.is_empty() {
            prompt.push_str(&format!(" ({})", metadata.join(", ")));
        }
        prompt.push_str(&format!(":\n{}\n\n", document.content));
    }
    prompt
}

fn system_prompt(client: &Client, documents: &[Document], criteria: &str) -> String {
    if let Some(prompt) = client
        .cfg
        .model_config
        .provider_opts
        .get("rerank_prompt")
        .and_then(Value::as_str)
        .filter(|prompt| !prompt.trim().is_empty())
    {
        return prompt.to_owned();
    }

    let mut prompt = String::from(
        "You are a reranking model.\n\
Given a search query and a list of documents, you assign each document a relevance score between 0 and 1.\n\
Higher scores mean more relevant.",
    );
    if !criteria.is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(criteria);
    }
    prompt.push_str(&format!(
        "\n\nYou MUST carefully evaluate each document's relevance and assign DIFFERENT scores to reflect varying degrees of relevance.\n\
Not all documents are equally relevant - differentiate between them.\n\
{JSON_FORMAT_INSTRUCTION}\n\n\
IMPORTANT: You have been given {} documents, so you MUST return exactly {} scores in the \"scores\" array.\n\
Each score must be a number between 0 and 1, where 1 is most relevant.",
        documents.len(),
        documents.len()
    ));
    prompt
}

pub(crate) fn build_rerank_request(
    client: &Client,
    query: &str,
    documents: &[Document],
    criteria: &str,
) -> Value {
    let conversation = Conversation {
        system_instruction: system_prompt(client, documents, criteria),
        steps: vec![json!({
            "type": "user_input",
            "content": [{"type": "text", "text": documents_prompt(query, documents)}]
        })],
    };
    let mut config = generation_config(&client.cfg, &client.warn);
    let store = client.cfg.model_options.models_dev_store();
    if supports_thinking(store, &client.cfg.id(), &client.cfg.model_config.model) {
        apply_lowest_thinking(&mut config);
    }
    let mut body = new_interaction(&client.cfg, &conversation, Some(&config));
    body["response_format"] = json!([{
        "type": "text",
        "mime_type": "application/json",
        "schema": {
            "type": "object",
            "properties": {
                "scores": {"type": "array", "items": {"type": "number"}}
            },
            "required": ["scores"]
        }
    }]);
    body
}

fn output_text(interaction: &Value) -> String {
    interaction
        .get("steps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|step| step.get("type").and_then(Value::as_str) == Some("model_output"))
        .filter_map(|step| step.get("content").and_then(Value::as_array))
        .flatten()
        .filter(|content| content.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|content| content.get("text").and_then(Value::as_str))
        .collect()
}

fn parse_scores(raw: &str, expected: usize) -> Result<Vec<f64>> {
    #[derive(Deserialize)]
    struct Response {
        scores: Vec<f64>,
    }

    let response: Response = serde_json::from_str(raw.trim())
        .map_err(|e| Error::Provider(format!("failed to parse rerank JSON: {e}")))?;
    if response.scores.len() != expected {
        return Err(Error::Provider(format!(
            "expected {expected} scores, got {}",
            response.scores.len()
        )));
    }
    Ok(response.scores)
}

#[async_trait::async_trait]
impl RerankingProvider for Client {
    async fn rerank(
        &self,
        ctx: &Context,
        query: &str,
        documents: &[Document],
        criteria: &str,
    ) -> Result<Vec<f64>> {
        if documents.is_empty() {
            return Ok(Vec::new());
        }

        let body = build_rerank_request(self, query, documents, criteria);
        let response = self
            .send_interaction(ctx, &body, "application/json")
            .await?;
        let interaction: Value = response
            .json()
            .await
            .map_err(|e| Error::Provider(format!("gemini rerank response is invalid JSON: {e}")))?;
        if interaction.get("status").and_then(Value::as_str) != Some("completed") {
            return Err(Error::Provider(format!(
                "gemini interaction ended with status {}",
                interaction
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            )));
        }
        let text = output_text(&interaction);
        if text.is_empty() {
            return Err(Error::Provider(
                "no text output found in Gemini response for structured JSON".into(),
            ));
        }
        parse_scores(&text, documents.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_includes_query_documents_and_metadata() {
        let documents = vec![Document {
            content: "body".into(),
            source_path: "a.md".into(),
            metadata: [("section".into(), "intro".into())].into(),
            ..Default::default()
        }];
        assert_eq!(
            documents_prompt("query", &documents),
            "Query:\nquery\n\nDocuments:\n[0] (source: a.md, section: intro):\nbody\n\n"
        );
    }

    #[test]
    fn scores_are_strict_json_with_exact_cardinality() {
        assert_eq!(
            parse_scores(r#" {"scores":[0.25,1]} "#, 2).unwrap(),
            vec![0.25, 1.0]
        );
        assert!(parse_scores(r#"{"scores":[1]}"#, 2)
            .unwrap_err()
            .to_string()
            .contains("expected 2 scores, got 1"));
    }
}
