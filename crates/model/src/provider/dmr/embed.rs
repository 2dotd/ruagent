//! Port of `dmr/embed.go`: embeddings and rerank against the local runner.
//!
//! Lands as free functions because `Client` does not exist yet; `client.rs`
//! will add the delegating `Client::create_embedding` /
//! `Client::create_batch_embedding` / `Client::rerank` wrappers (Go is
//! methods on `*Client`).

// client.rs consumes these in the next slice; Go keeps everything here
// package-private, and the crate has no package-private.
#![allow(dead_code)]

use ruagent_core::provider::{BatchEmbeddingResult, Document, EmbeddingResult};
use ruagent_core::{Context, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::httpclient::{HttpClient, RetryPolicy};
use crate::provider::oaistream;

/// Go `CreateBatchEmbedding`: embedding vectors for multiple texts with
/// usage tracking. The OpenAI SDK call becomes a direct POST so the slice
/// does not depend on `Client`; non-2xx responses go through
/// `oaistream::wrap_http_error` (Go `WrapOpenAIError`), matching the
/// openai/anthropic client template.
pub(crate) async fn create_batch_embedding(
    ctx: &Context,
    http: &HttpClient,
    base_url: &str,
    model: &str,
    texts: &[String],
) -> Result<BatchEmbeddingResult> {
    if texts.is_empty() {
        return Ok(BatchEmbeddingResult {
            embeddings: vec![],
            ..Default::default()
        });
    }

    tracing::debug!(
        model,
        batch_size = texts.len(),
        base_url,
        "Creating DMR embeddings"
    );

    let url = format!("{}/embeddings", base_url.trim_end_matches('/'));
    let req = http
        .inner()
        .post(&url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(
            serde_json::to_vec(&json!({ "model": model, "input": texts }))
                .map_err(|e| Error::Provider(format!("failed to create embeddings: {e}")))?,
        )
        .build()
        .map_err(|e| Error::Provider(format!("failed to create embeddings: {e}")))?;

    let resp = http
        .send(ctx, req, RetryPolicy::none())
        .await
        .map_err(|e| Error::Provider(format!("failed to create embeddings: {e}")))?;
    let status = resp.status().as_u16();
    if status >= 400 {
        let headers = resp.headers().clone();
        let body = resp.bytes().await.unwrap_or_default();
        return Err(oaistream::wrap_http_error(
            "POST", &url, status, &headers, &body,
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| anyhow::anyhow!("failed to create embeddings: {e}"))?;

    #[derive(Deserialize)]
    struct EmbeddingsResponse {
        #[serde(default)]
        data: Vec<EmbeddingData>,
        #[serde(default)]
        usage: Usage,
    }
    #[derive(Deserialize)]
    struct EmbeddingData {
        // Go leaves a missing embedding nil and maps it to an empty vec.
        #[serde(default)]
        embedding: Vec<f64>,
    }
    #[derive(Deserialize, Default)]
    struct Usage {
        #[serde(default)]
        prompt_tokens: i64,
        #[serde(default)]
        total_tokens: i64,
    }

    let response: EmbeddingsResponse = serde_json::from_slice(&bytes)
        .map_err(|e| anyhow::anyhow!("failed to create embeddings: {e}"))?;

    if response.data.len() != texts.len() {
        return Err(anyhow::anyhow!(
            "expected {} embeddings, got {}",
            texts.len(),
            response.data.len()
        )
        .into());
    }

    // Go: slices.Clip(slices.Clone(...)) with nil → empty — a no-op on an
    // owned Vec, kept for the record.
    let embeddings: Vec<Vec<f64>> = response
        .data
        .into_iter()
        .map(|d| d.embedding)
        .collect();

    tracing::debug!(
        batch_size = embeddings.len(),
        dimension = embeddings[0].len(),
        input_tokens = response.usage.prompt_tokens,
        total_tokens = response.usage.total_tokens,
        "DMR embeddings created"
    );

    Ok(BatchEmbeddingResult {
        embeddings,
        input_tokens: response.usage.prompt_tokens,
        total_tokens: response.usage.total_tokens,
        cost: 0.0, // DMR is local/free
    })
}

/// Go `CreateEmbedding`: one vector with usage tracking.
pub(crate) async fn create_embedding(
    ctx: &Context,
    http: &HttpClient,
    base_url: &str,
    model: &str,
    text: &str,
) -> Result<EmbeddingResult> {
    let batch =
        create_batch_embedding(ctx, http, base_url, model, &[text.to_string()]).await?;
    if batch.embeddings.is_empty() {
        return Err(anyhow::anyhow!("no embedding returned from DMR").into());
    }
    Ok(EmbeddingResult {
        embedding: batch.embeddings[0].clone(),
        input_tokens: batch.input_tokens,
        total_tokens: batch.total_tokens,
        cost: batch.cost,
    })
}

/// `rerankRequest`: the JSON body sent to the DMR /rerank endpoint.
#[derive(Serialize)]
struct RerankRequest {
    model: String,
    query: String,
    documents: Vec<String>,
}

/// `rerankResponse`: the JSON body returned by the DMR /rerank endpoint.
/// Go's decoder leaves absent fields at zero, so every field defaults.
#[derive(Deserialize, Default)]
struct RerankResponse {
    #[serde(default)]
    results: Vec<RerankResult>,
    #[serde(default)]
    usage: RerankUsage,
}

#[derive(Deserialize)]
struct RerankResult {
    #[serde(default)]
    index: i64,
    #[serde(default)]
    relevance_score: f64,
}

#[derive(Deserialize, Default)]
struct RerankUsage {
    #[serde(default)]
    prompt_tokens: i64,
    #[serde(default)]
    total_tokens: i64,
}

/// Go `rerankBaseURL`: extracts the scheme://host portion of the OpenAI
/// base URL. The /rerank endpoint lives at the host root, not under
/// /engines/v1/. Go's `cmp.Or` defaults (scheme "http", host
/// "127.0.0.1:12434") cover scheme-less inputs that `url.Parse` accepts but
/// `reqwest::Url::parse` rejects — those surface as the Go "invalid base
/// URL" error instead (ledger deviation).
pub(crate) fn rerank_base_url(openai_base_url: &str) -> Result<String> {
    let u = reqwest::Url::parse(openai_base_url)
        .map_err(|e| anyhow::anyhow!("invalid base URL: {e}"))?;
    let scheme = if u.scheme().is_empty() {
        "http"
    } else {
        u.scheme()
    };
    let host = u.host_str().unwrap_or("");
    let host = if host.is_empty() {
        "127.0.0.1:12434"
    } else {
        host
    };
    Ok(format!("{scheme}://{host}"))
}

/// Go `Rerank`: scores documents by relevance to the query using a
/// reranking model. Returns relevance scores in the same order as input
/// documents. Go posts via the bare `httpClient` (no SDK, no status-error
/// typing), so failures keep the plain Go error text via `Error::Other`.
pub(crate) async fn rerank(
    ctx: &Context,
    http: &HttpClient,
    base_url: &str,
    model: &str,
    query: &str,
    documents: &[Document],
    criteria: &str,
) -> Result<Vec<f64>> {
    if documents.is_empty() {
        return Ok(vec![]);
    }

    let start = std::time::Instant::now();

    if !criteria.is_empty() {
        tracing::warn!(model, "DMR reranking does not support custom criteria");
    }

    let document_strings: Vec<String> =
        documents.iter().map(|doc| doc.content.clone()).collect();

    let rerank_url = format!("{}/rerank", rerank_base_url(base_url)?);

    let req_data = serde_json::to_vec(&RerankRequest {
        model: model.to_string(),
        query: query.to_string(),
        documents: document_strings,
    })
    .map_err(|e| anyhow::anyhow!("failed to marshal rerank request: {e}"))?;

    tracing::debug!(
        model,
        url = %rerank_url,
        num_documents = documents.len(),
        "DMR reranking"
    );

    let req = http
        .inner()
        .post(&rerank_url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(req_data)
        .build()
        .map_err(|e| anyhow::anyhow!("failed to create rerank request: {e}"))?;

    let resp = http
        .send(ctx, req, RetryPolicy::none())
        .await
        .map_err(|e| anyhow::anyhow!("rerank request failed: {e}"))?;

    let status = resp.status().as_u16();
    if status != 200 {
        let body = resp.bytes().await.unwrap_or_default();
        return Err(anyhow::anyhow!(
            "rerank request failed with status {status}: {}",
            String::from_utf8_lossy(&body)
        )
        .into());
    }

    let bytes = resp
        .bytes()
        .await
        .map_err(|e| anyhow::anyhow!("failed to decode rerank response: {e}"))?;
    let rerank_resp: RerankResponse = serde_json::from_slice(&bytes)
        .map_err(|e| anyhow::anyhow!("failed to decode rerank response: {e}"))?;

    if rerank_resp.results.len() != documents.len() {
        return Err(anyhow::anyhow!(
            "expected {} rerank scores, got {}",
            documents.len(),
            rerank_resp.results.len()
        )
        .into());
    }

    // Map results back to input order and apply sigmoid normalization.
    // Sigmoid preserves absolute magnitude: positive logits → >0.5,
    // negative → <0.5.
    let mut scores = vec![0.0f64; documents.len()];
    for result in rerank_resp.results {
        if result.index < 0 || result.index as usize >= documents.len() {
            return Err(anyhow::anyhow!("invalid result index {}", result.index).into());
        }
        scores[result.index as usize] = sigmoid(result.relevance_score);
    }

    tracing::debug!(
        model,
        num_scores = scores.len(),
        prompt_tokens = rerank_resp.usage.prompt_tokens,
        total_tokens = rerank_resp.usage.total_tokens,
        duration_ms = start.elapsed().as_millis() as i64,
        "DMR reranking complete"
    );

    Ok(scores)
}

/// Go `sigmoid`: 1 / (1 + exp(-x)).
fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::Error;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Port of `TestCreateBatchEmbedding_429SurfacesAsStatusError`
    /// (embed_test.go): a 429 from the embeddings endpoint must surface as
    /// `Error::Status` (Go `*modelerrors.StatusError`) so the StartableToolSet
    /// backoff gate can arm. Go additionally cross-checks that the underlying
    /// `*openaisdk.Error` stays reachable through the chain; RU folds the SDK
    /// error into the Status message via `wrap_http_error`, so the
    /// cross-check becomes a message-content assertion.
    #[tokio::test]
    async fn create_batch_embedding_429_surfaces_as_status_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/embeddings"))
            .respond_with(
                ResponseTemplate::new(429)
                    .insert_header("content-type", "application/json")
                    .insert_header("x-should-retry", "false")
                    .set_body_string(
                        r#"{"error":{"message":"rate limit exceeded","type":"requests","code":"rate_limit_exceeded"}}"#,
                    ),
            )
            .mount(&server)
            .await;

        let ctx = Context::background();
        let http = HttpClient::new();
        let err = create_batch_embedding(
            &ctx,
            &http,
            &format!("{}/v1", server.uri()),
            "ai/nomic-embed-text",
            &["hello".to_string()],
        )
        .await
        .expect_err("expected error from 429 response");

        // The critical assertion: the error must carry the status so the
        // backoff gate can arm.
        match &err {
            Error::Status { status, .. } => assert_eq!(*status, 429),
            other => panic!(
                "error must be Error::Status so the backoff gate can arm, got {other:?}"
            ),
        }
        // Go cross-check: the underlying SDK error text is reachable.
        assert!(
            err.to_string().contains("rate limit exceeded"),
            "underlying error text must be reachable through the chain: {err}"
        );
    }
}