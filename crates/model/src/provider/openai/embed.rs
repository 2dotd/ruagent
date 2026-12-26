//! Port of the OpenAI embeddings path (`provider/openai/client.go`
//! `CreateEmbedding`/`CreateBatchEmbedding`, client.go:1161-1260): embedding
//! vectors against the OpenAI-compatible `/embeddings` endpoint.
//!
//! Lands as free functions taking a [`Client`]; `client.rs` only exposes the
//! tiny `build_json_post` helper (the `api_key`/`query` fields are private
//! there) plus the `as_embedding`/`as_batch_embedding` dispatch. Rerank
//! (client.go:1262+) is NOT ported: Go routes it through
//! `pkg/rag/prompts/rerank.go`, which is out of model scope — `as_reranking`
//! stays `None` (docs/port/model.md).

use async_trait::async_trait;
use ruagent_core::provider::{
    BatchEmbeddingProvider, BatchEmbeddingResult, EmbeddingProvider, EmbeddingResult,
};
use ruagent_core::{Context, Result};
use serde::Deserialize;
use serde_json::json;

use super::client::Client;

/// Go `CreateBatchEmbedding` (client.go:1191): embedding vectors for
/// multiple texts with usage tracking; OpenAI supports up to 2048 inputs per
/// request. Go calls through the openai-go SDK; RU POSTs
/// `{"model": …, "input": […]}` via [`Client::build_json_post`]
/// (`Accept: application/json`, not SSE) and reuses [`Client::send`], so
/// non-2xx goes through `oaistream::wrap_http_error` → `Error::Status`,
/// exactly like the chat path (429/5xx stay downcastable for the backoff
/// gate). Deviations (ledger): Go prefixes every SDK error with
/// `failed to create batch embeddings: ` — RU drops that prefix on status
/// errors (`send` wraps directly) and keeps the httpclient text on
/// transport failures; decode failures keep the prefixed text via
/// `Error::Other`.
pub(crate) async fn create_batch_embedding(
    ctx: &Context,
    client: &Client,
    texts: &[String],
) -> Result<BatchEmbeddingResult> {
    if texts.is_empty() {
        return Ok(BatchEmbeddingResult {
            embeddings: vec![],
            ..Default::default()
        });
    }

    const MAX_BATCH_SIZE: usize = 2048;
    if texts.len() > MAX_BATCH_SIZE {
        return Err(anyhow::anyhow!(
            "batch size {} exceeds OpenAI limit of {}",
            texts.len(),
            MAX_BATCH_SIZE
        )
        .into());
    }

    let model = client.cfg.model_config.model.clone();
    tracing::debug!(
        model = %model,
        batch_size = texts.len(),
        "Creating OpenAI batch embeddings"
    );

    let req = client.build_json_post("embeddings", &json!({ "model": model, "input": texts }))?;
    let resp = client.send(ctx, req).await?;
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| anyhow::anyhow!("failed to create batch embeddings: {e}"))?;

    let response: EmbeddingsResponse = serde_json::from_slice(&bytes)
        .map_err(|e| anyhow::anyhow!("failed to create batch embeddings: {e}"))?;

    if response.data.len() != texts.len() {
        return Err(anyhow::anyhow!(
            "expected {} embeddings, got {}",
            texts.len(),
            response.data.len()
        )
        .into());
    }

    // Go: slices.Clip(slices.Clone(…)) with nil → empty — a no-op on an
    // owned Vec; the Option maps Go's nil embedding (absent or null) to an
    // empty vec.
    let embeddings: Vec<Vec<f64>> = response
        .data
        .into_iter()
        .map(|d| d.embedding.unwrap_or_default())
        .collect();

    tracing::debug!(
        batch_size = embeddings.len(),
        dimension = embeddings[0].len(),
        input_tokens = response.usage.prompt_tokens,
        total_tokens = response.usage.total_tokens,
        "OpenAI batch embeddings created"
    );

    Ok(BatchEmbeddingResult {
        embeddings,
        input_tokens: response.usage.prompt_tokens,
        total_tokens: response.usage.total_tokens,
        cost: 0.0, // Cost calculated at strategy level using models.dev pricing
    })
}

/// Go `CreateEmbedding` (client.go:1161): one vector with usage tracking —
/// delegates to the batch call with a single text.
pub(crate) async fn create_embedding(
    ctx: &Context,
    client: &Client,
    text: &str,
) -> Result<EmbeddingResult> {
    let batch = create_batch_embedding(ctx, client, &[text.to_string()]).await?;
    // Defensive, like Go: the cardinality check in the batch call makes
    // this unreachable (one text in, at least one vector out).
    if batch.embeddings.is_empty() {
        return Err(anyhow::anyhow!("no embedding returned from OpenAI").into());
    }
    Ok(EmbeddingResult {
        embedding: batch.embeddings[0].clone(),
        input_tokens: batch.input_tokens,
        total_tokens: batch.total_tokens,
        cost: batch.cost,
    })
}

/// `EmbeddingNewResponse` (openai-go): `{data: [{embedding}], usage}`.
#[derive(Deserialize)]
struct EmbeddingsResponse {
    #[serde(default)]
    data: Vec<EmbeddingData>,
    #[serde(default)]
    usage: Usage,
}

#[derive(Deserialize)]
struct EmbeddingData {
    // Go leaves a missing or null embedding nil and maps it to an empty vec.
    #[serde(default)]
    embedding: Option<Vec<f64>>,
}

#[derive(Deserialize, Default)]
struct Usage {
    #[serde(default)]
    prompt_tokens: i64,
    #[serde(default)]
    total_tokens: i64,
}

/// Go `CreateEmbedding` (method on `*Client`).
#[async_trait]
impl EmbeddingProvider for Client {
    async fn create_embedding(&self, ctx: &Context, text: &str) -> Result<EmbeddingResult> {
        create_embedding(ctx, self, text).await
    }
}

/// Go `CreateBatchEmbedding` (method on `*Client`).
#[async_trait]
impl BatchEmbeddingProvider for Client {
    async fn create_batch_embedding(
        &self,
        ctx: &Context,
        texts: &[String],
    ) -> Result<BatchEmbeddingResult> {
        create_batch_embedding(ctx, self, texts).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ruagent_core::provider::{BatchEmbeddingProvider, EmbeddingProvider, Provider};
    use serde_json::Value;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::config::{environment::MapEnvProvider, ModelConfig, ModelConfigExt};

    const EMBED_MODEL: &str = "text-embedding-3-small";

    /// Go embed_test.go's fixture: a custom provider via
    /// `api_type: openai_chatcompletions` → no auth required. base_url
    /// `{base}/v1` mirrors the `mc` helper in openai/client/tests.rs, kept
    /// local so this file does not depend on the in-flight tests there.
    async fn client_for(server: &MockServer) -> Client {
        let mut cfg = ModelConfig::new("openai", EMBED_MODEL);
        cfg.base_url = format!("{}/v1", server.uri());
        cfg.provider_opts
            .insert("api_type".into(), json!("openai_chatcompletions"));
        Client::new(
            &Context::background(),
            cfg,
            Arc::new(MapEnvProvider::new(std::iter::empty::<(&str, &str)>())),
            vec![],
        )
        .await
        .expect("custom provider client should construct without auth")
    }

    /// Port of `TestCreateBatchEmbedding_429SurfacesAsStatusError`
    /// (embed_test.go): a 429 from the embeddings endpoint must surface as
    /// `Error::Status` (Go `*modelerrors.StatusError`) so the
    /// StartableToolSet backoff gate can arm. Go additionally cross-checks
    /// that the underlying `*openaisdk.Error` stays reachable through the
    /// chain; RU folds the SDK error into the Status message via
    /// `wrap_http_error`, so the cross-check becomes a message-content
    /// assertion (same adaptation as the dmr embed port).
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

        let client = client_for(&server).await;
        let err = create_batch_embedding(&Context::background(), &client, &["hello".to_string()])
            .await
            .expect_err("expected error from 429 response");

        // The critical assertion: the error must carry the status so the
        // backoff gate can arm.
        match &err {
            ruagent_core::Error::Status { status, .. } => assert_eq!(*status, 429),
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

    /// Port of `TestCreateBatchEmbedding_5xxSurfacesAsStatusError`
    /// (embed_test.go): 5xx errors from the embeddings endpoint also surface
    /// as `Error::Status` — wrapped by `wrap_http_error` the same way 429s
    /// are.
    #[tokio::test]
    async fn create_batch_embedding_5xx_surfaces_as_status_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/embeddings"))
            .respond_with(
                ResponseTemplate::new(503)
                    .insert_header("content-type", "application/json")
                    .insert_header("x-should-retry", "false")
                    .set_body_string(
                        r#"{"error":{"message":"service unavailable","type":"server_error"}}"#,
                    ),
            )
            .mount(&server)
            .await;

        let client = client_for(&server).await;
        let err = create_batch_embedding(&Context::background(), &client, &["hello".to_string()])
            .await
            .expect_err("expected error from 503 response");

        match &err {
            ruagent_core::Error::Status { status, .. } => assert_eq!(*status, 503),
            other => panic!(
                "error must be Error::Status (retryable-per-file at the strategy level), got {other:?}"
            ),
        }
        assert!(
            err.to_string().contains("service unavailable"),
            "the chain must stay intact: {err}"
        );
    }

    /// New: wire shape, input order and usage mapping — POST
    /// `{base}/v1/embeddings` with `{"model": …, "input": […]}` and
    /// `Accept: application/json` (not SSE); embeddings come back in input
    /// order; tokens come from `usage`; cost stays 0 (strategy-level).
    #[tokio::test]
    async fn create_batch_embedding_wire_shape_order_and_usage() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/embeddings"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"data":[{"embedding":[0.1,0.2]},{"embedding":[0.3,0.4]}],"usage":{"prompt_tokens":10,"total_tokens":12}}"#,
            ))
            .mount(&server)
            .await;

        let client = client_for(&server).await;
        let texts = vec!["alpha".to_string(), "beta".to_string()];
        let result = create_batch_embedding(&Context::background(), &client, &texts)
            .await
            .unwrap();

        assert_eq!(result.embeddings, vec![vec![0.1, 0.2], vec![0.3, 0.4]]);
        assert_eq!(result.input_tokens, 10);
        assert_eq!(result.total_tokens, 12);
        assert_eq!(result.cost, 0.0);

        let reqs = server.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].url.path(), "/v1/embeddings");
        assert_eq!(
            reqs[0]
                .headers
                .get(http::header::ACCEPT)
                .and_then(|v| v.to_str().ok()),
            Some("application/json"),
            "the embeddings endpoint expects JSON, not an SSE stream"
        );
        assert_eq!(
            reqs[0]
                .headers
                .get(http::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
        let body: Value = serde_json::from_slice(&reqs[0].body).unwrap();
        assert_eq!(body, json!({ "model": EMBED_MODEL, "input": ["alpha", "beta"] }));
    }

    /// New: an empty batch short-circuits — empty result, no request.
    #[tokio::test]
    async fn create_batch_embedding_empty_input_skips_request() {
        let server = MockServer::start().await;
        let client = client_for(&server).await;

        let result = create_batch_embedding(&Context::background(), &client, &[])
            .await
            .unwrap();
        assert!(result.embeddings.is_empty());
        assert_eq!(result.input_tokens, 0);
        assert_eq!(result.total_tokens, 0);
        assert_eq!(result.cost, 0.0);

        let reqs = server.received_requests().await.unwrap();
        assert!(reqs.is_empty(), "empty batch must not send a request");
    }

    /// New: more than 2048 texts is rejected before any request.
    #[tokio::test]
    async fn create_batch_embedding_rejects_oversized_batch() {
        let server = MockServer::start().await;
        let client = client_for(&server).await;
        let texts: Vec<String> = (0..2049).map(|i| format!("t{i}")).collect();

        let err = create_batch_embedding(&Context::background(), &client, &texts)
            .await
            .expect_err("oversized batch must be rejected");
        // Go returns an untyped fmt.Errorf → Error::Other.
        assert!(
            matches!(&err, ruagent_core::Error::Other(_)),
            "unexpected error: {err:?}"
        );
        assert_eq!(
            err.to_string(),
            "batch size 2049 exceeds OpenAI limit of 2048"
        );

        let reqs = server.received_requests().await.unwrap();
        assert!(reqs.is_empty(), "no request for an oversized batch");
    }

    /// New: response cardinality must match the input count.
    #[tokio::test]
    async fn create_batch_embedding_cardinality_mismatch_is_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/embeddings"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"data":[{"embedding":[0.1]}],"usage":{"prompt_tokens":1,"total_tokens":1}}"#,
            ))
            .mount(&server)
            .await;

        let client = client_for(&server).await;
        let texts = vec!["alpha".to_string(), "beta".to_string()];
        let err = create_batch_embedding(&Context::background(), &client, &texts)
            .await
            .expect_err("cardinality mismatch must be an error");
        assert_eq!(err.to_string(), "expected 2 embeddings, got 1");
    }

    /// New: a null or absent `embedding` becomes an empty vec (Go maps the
    /// SDK's nil slice), with input order preserved.
    #[tokio::test]
    async fn create_batch_embedding_null_and_absent_embeddings_are_empty_vecs() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/embeddings"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"data":[{"embedding":[0.5]},{"embedding":null},{}],"usage":{}}"#,
            ))
            .mount(&server)
            .await;

        let client = client_for(&server).await;
        let texts = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let result = create_batch_embedding(&Context::background(), &client, &texts)
            .await
            .unwrap();
        assert_eq!(result.embeddings, vec![vec![0.5], vec![], vec![]]);
        assert_eq!(result.input_tokens, 0);
        assert_eq!(result.total_tokens, 0);
    }

    /// New: `create_embedding` delegates to the batch call with one text and
    /// returns the first vector plus tokens/cost. (The Go
    /// "no embedding returned from OpenAI" branch is defensive-only: the
    /// cardinality check makes it unreachable — same in RU.)
    #[tokio::test]
    async fn create_embedding_delegates_to_batch_and_returns_first_vector() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/embeddings"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"data":[{"embedding":[0.1,0.2,0.3]}],"usage":{"prompt_tokens":5,"total_tokens":7}}"#,
            ))
            .mount(&server)
            .await;

        let client = client_for(&server).await;
        let result = create_embedding(&Context::background(), &client, "hello")
            .await
            .unwrap();
        assert_eq!(result.embedding, vec![0.1, 0.2, 0.3]);
        assert_eq!(result.input_tokens, 5);
        assert_eq!(result.total_tokens, 7);
        assert_eq!(result.cost, 0.0);

        // Delegation shape: a single-text batch body.
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1);
        let body: Value = serde_json::from_slice(&reqs[0].body).unwrap();
        assert_eq!(body["input"], json!(["hello"]));
        assert_eq!(body["model"], json!(EMBED_MODEL));
    }

    /// New: the `Provider` dispatch exposes the embedding providers and
    /// keeps rerank `None` (deferred: `pkg/rag/prompts/rerank.go` not
    /// ported); dispatching through the trait objects actually works.
    #[tokio::test]
    async fn embedding_trait_dispatch_exposes_embedding_providers() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/embeddings"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"data":[{"embedding":[0.5,0.25]}],"usage":{"prompt_tokens":3,"total_tokens":3}}"#,
            ))
            .mount(&server)
            .await;

        let client = client_for(&server).await;
        assert!(Provider::as_embedding(&client).is_some());
        assert!(Provider::as_batch_embedding(&client).is_some());
        assert!(
            Provider::as_reranking(&client).is_none(),
            "rerank is deferred (pkg/rag/prompts/rerank.go not ported)"
        );

        let batch: &dyn BatchEmbeddingProvider = Provider::as_batch_embedding(&client).unwrap();
        let result = batch
            .create_batch_embedding(&Context::background(), &["hi".to_string()])
            .await
            .unwrap();
        assert_eq!(result.embeddings, vec![vec![0.5, 0.25]]);
        assert_eq!(result.input_tokens, 3);

        let single: &dyn EmbeddingProvider = Provider::as_embedding(&client).unwrap();
        let result = single
            .create_embedding(&Context::background(), "hi")
            .await
            .unwrap();
        assert_eq!(result.embedding, vec![0.5, 0.25]);
        assert_eq!(result.total_tokens, 3);
        assert_eq!(result.cost, 0.0);
    }
}