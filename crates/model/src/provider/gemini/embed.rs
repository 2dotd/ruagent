//! Port of `gemini/embed.go`: `CreateEmbedding` / `CreateBatchEmbedding`
//! over the embedding endpoints of the pinned genai SDK's routing.
//!
//! The Go methods call `client.Models.EmbedContent` (genai v1.81.0), which
//! picks among three endpoints: `{model}:batchEmbedContents` (Developer API,
//! and Vertex for gemini/maas embedding models with more than one content),
//! `{model}:embedContent` (Vertex, single content) and `{model}:predict`
//! (Vertex, non-gemini/maas models). The endpoint choice, request bodies and
//! response statistics keys differ per route; the converters below mirror the
//! SDK's `embedContentParametersPrivateTo{Mldev,Vertex}` /
//! `embedContentResponseFrom{Mldev,Vertex}` transformers.
//!
//! The Go methods read client state (the SDK client from `clientFn`,
//! `ModelConfig.Model`, `ProviderOpts`, `apiSurface`); here they become free
//! functions over [`EmbedTarget`] (the resolved wire inputs) so the embed
//! layer is testable before the client exists. `client.rs` calls these.

use std::error::Error as StdError;
use std::fmt;

use ruagent_core::{Context, Error};
use serde_json::{json, Map, Value};
use ruagent_support::modelerrors::BoxError;

use crate::config::ProviderOpts;
use crate::httpclient::{HttpClient, HttpError, RetryPolicy};
use crate::provider::contracts::{BatchEmbeddingResult, EmbeddingResult};
use crate::provider::providerutil;

use super::diagnostics::API_SURFACE_VERTEX_AI;
use super::wrap::{wrap_gemini_error, GeminiApiError};

/// Go `outputDimensionalityOpt`: the provider_opts key mapped to Gemini's
/// outputDimensionality.
const OUTPUT_DIMENSIONALITY_OPT: &str = "output_dimensionality";

/// Resolved wire inputs for embedding requests. Go equivalent: the `Client`
/// fields (`ModelConfig.Model`, `ProviderOpts`, `apiSurface`) plus the
/// `genai.Client` (base URL, API version, credentials) built in `NewClient`.
/// `base_url` must not carry a trailing slash; `api_version` is the resolved
/// version segment (`v1beta`, or `v1beta1/projects/…/locations/…` for a
/// Vertex client with project/location set).
pub struct EmbedTarget {
    pub base_url: String,
    pub api_version: String,
    /// One of the `diagnostics::API_SURFACE_*` constants.
    pub surface: String,
    pub model: String,
    /// `x-goog-api-key` value (Gemini Developer API).
    pub api_key: Option<String>,
    /// `Authorization: Bearer` token (Vertex token source / gateway).
    pub bearer: Option<String>,
}

/// Go `(c *Client).embedConfig`: builds the embedding request config from
/// provider_opts. Returns the validated `outputDimensionality` (`None` =
/// omit). `task_type` is deliberately not sent: Gemini Embedding 2 rejects
/// it.
pub fn embed_config(provider_opts: &ProviderOpts) -> Result<Option<i32>, Error> {
    let Some(raw) = provider_opts.get(OUTPUT_DIMENSIONALITY_OPT) else {
        return Ok(None);
    };
    let dims = providerutil::get_provider_opt_int64(provider_opts, OUTPUT_DIMENSIONALITY_OPT);
    match dims {
        Some(d) if d > 0 && d <= i32::MAX as i64 => Ok(Some(d as i32)),
        _ => Err(other(format!(
            "provider_opts.{OUTPUT_DIMENSIONALITY_OPT} must be a positive integer, got {raw}"
        ))),
    }
}

/// Go `(c *Client).vertexEmbedsOneContentPerRequest` mirrors the genai SDK
/// routing: on Vertex AI, Gemini embedding models other than
/// gemini-embedding-001 use embedContent, which accepts a single content per
/// request.
pub fn vertex_embeds_one_content_per_request(surface: &str, model: &str) -> bool {
    surface == API_SURFACE_VERTEX_AI && model.contains("gemini") && model != "gemini-embedding-001"
}

/// Go `(c *Client).CreateEmbedding`: generates an embedding vector for the
/// given text.
pub async fn create_embedding(
    ctx: &Context,
    http: &HttpClient,
    target: &EmbedTarget,
    provider_opts: &ProviderOpts,
    text: &str,
) -> Result<EmbeddingResult, Error> {
    let batch =
        create_batch_embedding(ctx, http, target, provider_opts, &[text.to_owned()]).await?;
    if batch.embeddings.is_empty() {
        return Err(other("no embedding returned from Gemini"));
    }
    Ok(EmbeddingResult {
        embedding: batch.embeddings[0].clone(),
        input_tokens: batch.input_tokens,
        total_tokens: batch.total_tokens,
        cost: batch.cost,
    })
}

/// Go `(c *Client).CreateBatchEmbedding`: generates embedding vectors for
/// multiple texts, in input order.
pub async fn create_batch_embedding(
    ctx: &Context,
    http: &HttpClient,
    target: &EmbedTarget,
    provider_opts: &ProviderOpts,
    texts: &[String],
) -> Result<BatchEmbeddingResult, Error> {
    if texts.is_empty() {
        // Go returns before the config validation and any client construction.
        return Ok(BatchEmbeddingResult::default());
    }

    let dims = embed_config(provider_opts)?;

    tracing::debug!(
        model = %target.model,
        batch_size = texts.len(),
        "Creating Gemini embeddings"
    );

    let raw = if vertex_embeds_one_content_per_request(&target.surface, &target.model) {
        embed_each(ctx, http, target, texts, dims).await?
    } else {
        embed_once(ctx, http, target, texts, dims).await?
    };

    if raw.len() != texts.len() {
        return Err(other(format!(
            "expected {} embeddings, got {}",
            texts.len(),
            raw.len()
        )));
    }

    let mut embeddings: Vec<Vec<f64>> = Vec::with_capacity(raw.len());
    let mut input_tokens = 0i64;
    let dims0 = raw[0].values.len();
    for (i, e) in raw.iter().enumerate() {
        if e.values.is_empty() {
            return Err(other(format!(
                "gemini returned an empty embedding at index {i}"
            )));
        }
        if e.values.len() != dims0 {
            return Err(other(format!(
                "gemini returned inconsistent embedding dimensions: index 0 has {dims0}, index {i} has {}",
                e.values.len()
            )));
        }
        embeddings.push(e.values.clone());
        input_tokens += e.tokens;
    }
    // Embeddings have no output tokens; Gemini Developer API reports no usage at all.
    let result = BatchEmbeddingResult {
        embeddings,
        input_tokens,
        total_tokens: input_tokens,
        cost: 0.0,
    };

    tracing::debug!(
        batch_size = result.embeddings.len(),
        dimension = result.embeddings[0].len(),
        input_tokens = result.input_tokens,
        "Gemini embeddings created"
    );

    Ok(result)
}

/// One parsed embedding: the vector and the input tokens its response
/// statistics reported (0 when unreported).
#[derive(Debug, Clone)]
struct ParsedEmbedding {
    values: Vec<f64>,
    tokens: i64,
}

/// The endpoint the pinned genai SDK's `Models.EmbedContent` routes a call
/// with `contents` contents to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EmbedRoute {
    BatchEmbedContents,
    EmbedContent,
    Predict,
}

/// genai `(m *Models).EmbedContent` routing for one `embed()` call. The
/// maas error mirrors the SDK's pre-request check.
fn embed_route(surface: &str, model: &str, contents: usize) -> Result<EmbedRoute, Error> {
    if surface != API_SURFACE_VERTEX_AI {
        return Ok(EmbedRoute::BatchEmbedContents);
    }
    if is_vertex_embed_content_model(model) {
        if contents > 1 {
            if is_vertex_maas_model(model) {
                return Err(embed_failed(plain(
                    "the embedContent API for this model only supports one content at a time"
                        .to_owned(),
                )));
            }
            return Ok(EmbedRoute::BatchEmbedContents);
        }
        return Ok(EmbedRoute::EmbedContent);
    }
    Ok(EmbedRoute::Predict)
}

/// genai `tIsVertexEmbedContentModel`: gemini/maas after the last "/".
fn is_vertex_embed_content_model(model: &str) -> bool {
    let id = model.rsplit('/').next().unwrap_or(model);
    id.contains("gemini") || id.contains("maas")
}

/// genai `tIsVertexMaasModel`.
fn is_vertex_maas_model(model: &str) -> bool {
    model.rsplit('/').next().unwrap_or(model).contains("maas")
}

/// genai `tModel`: the model path parameter for the URL. Empty or
/// query/`..`-bearing models are rejected as in the SDK.
fn t_model(vertex: bool, model: &str) -> Result<String, Error> {
    if model.is_empty() {
        return Err(embed_failed(plain("tModel: model is empty".to_owned())));
    }
    if model.contains('?') || model.contains('&') || model.contains("..") {
        return Err(embed_failed(plain(
            "tModel: invalid model parameter".to_owned(),
        )));
    }
    if vertex {
        if model.starts_with("projects/")
            || model.starts_with("models/")
            || model.starts_with("publishers/")
        {
            return Ok(model.to_owned());
        }
        if let Some((publisher, rest)) = model.split_once('/') {
            return Ok(format!("publishers/{publisher}/models/{rest}"));
        }
        return Ok(format!("publishers/google/models/{model}"));
    }
    if model.starts_with("models/") || model.starts_with("tunedModels/") {
        return Ok(model.to_owned());
    }
    Ok(format!("models/{model}"))
}

/// The request URL for one route: `{base}/{api_version}/{model}:{suffix}`.
fn embed_url(target: &EmbedTarget, route: EmbedRoute) -> Result<String, Error> {
    let vertex = target.surface == API_SURFACE_VERTEX_AI;
    let model = t_model(vertex, &target.model)?;
    let suffix = match route {
        EmbedRoute::BatchEmbedContents => "batchEmbedContents",
        EmbedRoute::EmbedContent => "embedContent",
        EmbedRoute::Predict => "predict",
    };
    Ok(format!(
        "{}/{}/{}:{}",
        target.base_url, target.api_version, model, suffix
    ))
}

/// genai `NewContentFromText(text, RoleUser)` as a wire object.
fn content_object(text: &str) -> Value {
    json!({ "parts": [{ "text": text }], "role": "user" })
}

/// The body for one `embed()` call. Key placement follows the SDK's
/// converters: the Developer API batch puts `model` and a bare
/// `outputDimensionality` on each request entry; the Vertex batch puts an
/// `embedContentConfig` there and no per-entry model; Vertex embedContent
/// carries `content` + `embedContentConfig`; Vertex predict carries raw
/// `instances[].content` strings + `parameters`.
fn embed_body(
    target: &EmbedTarget,
    route: EmbedRoute,
    texts: &[String],
    dims: Option<i32>,
) -> Result<Value, Error> {
    let vertex = target.surface == API_SURFACE_VERTEX_AI;
    match route {
        EmbedRoute::Predict => {
            let mut body = Map::new();
            body.insert(
                "instances".to_owned(),
                Value::Array(
                    texts
                        .iter()
                        .map(|t| json!({ "content": t }))
                        .collect(),
                ),
            );
            if let Some(d) = dims {
                body.insert(
                    "parameters".to_owned(),
                    json!({ "outputDimensionality": d }),
                );
            }
            Ok(Value::Object(body))
        }
        EmbedRoute::EmbedContent => {
            // The routing only picks this route for a single content.
            let text = texts.first().map(String::as_str).unwrap_or("");
            let mut body = Map::new();
            body.insert("content".to_owned(), content_object(text));
            if let Some(d) = dims {
                body.insert(
                    "embedContentConfig".to_owned(),
                    json!({ "outputDimensionality": d }),
                );
            }
            Ok(Value::Object(body))
        }
        EmbedRoute::BatchEmbedContents => {
            let model = t_model(vertex, &target.model)?;
            let requests: Vec<Value> = texts
                .iter()
                .map(|t| {
                    let mut entry = Map::new();
                    if !vertex {
                        entry.insert("model".to_owned(), Value::String(model.clone()));
                    }
                    entry.insert("content".to_owned(), content_object(t));
                    match dims {
                        Some(d) if vertex => {
                            entry.insert(
                                "embedContentConfig".to_owned(),
                                json!({ "outputDimensionality": d }),
                            );
                        }
                        Some(d) => {
                            entry.insert("outputDimensionality".to_owned(), json!(d));
                        }
                        None => {}
                    }
                    Value::Object(entry)
                })
                .collect();
            Ok(json!({ "requests": requests }))
        }
    }
}

/// Go `(c *Client).embed`: sends all contents in a single request.
async fn embed_once(
    ctx: &Context,
    http: &HttpClient,
    target: &EmbedTarget,
    texts: &[String],
    dims: Option<i32>,
) -> Result<Vec<ParsedEmbedding>, Error> {
    let route = embed_route(&target.surface, &target.model, texts.len())?;
    let body = send_embed(ctx, http, target, route, texts, dims).await?;
    Ok(parse_embeddings(
        route,
        target.surface == API_SURFACE_VERTEX_AI,
        &body,
    ))
}

/// Go `(c *Client).embedEach`: sends one request per content. Each response
/// must carry exactly one vector, otherwise texts and vectors would silently
/// misalign.
async fn embed_each(
    ctx: &Context,
    http: &HttpClient,
    target: &EmbedTarget,
    texts: &[String],
    dims: Option<i32>,
) -> Result<Vec<ParsedEmbedding>, Error> {
    let mut embeddings = Vec::with_capacity(texts.len());
    for (i, text) in texts.iter().enumerate() {
        let batch = embed_once(ctx, http, target, std::slice::from_ref(text), dims).await?;
        if batch.len() != 1 {
            // Go embedEach reports the misalignment plainly; only the SDK
            // send path carries the "failed to create embeddings" prefix.
            return Err(other(format!(
                "expected 1 embedding for input {i}, got {}",
                batch.len()
            )));
        }
        embeddings.push(batch[0].clone());
    }
    Ok(embeddings)
}

/// Builds, sends and answers one embedding request; returns the decoded
/// response body. Non-2xx replies become the wrapped Gemini API error
/// (Go: `fmt.Errorf("failed to create embeddings: %w", wrapGeminiError(err))`).
async fn send_embed(
    ctx: &Context,
    http: &HttpClient,
    target: &EmbedTarget,
    route: EmbedRoute,
    texts: &[String],
    dims: Option<i32>,
) -> Result<Value, Error> {
    let url = embed_url(target, route)?;
    let body = embed_body(target, route, texts, dims)?;

    let mut rb = http
        .inner()
        .post(&url)
        .header("content-type", "application/json");
    if let Some(key) = &target.api_key {
        rb = rb.header("x-goog-api-key", key);
    }
    if let Some(token) = &target.bearer {
        rb = rb.header("authorization", format!("Bearer {token}"));
    }
    let req = rb
        .body(serde_json::to_vec(&body)?)
        .build()
        .map_err(|e| Error::Provider(e.to_string()))?;

    let resp = match http.send(ctx, req, RetryPolicy::none()).await {
        Ok(resp) => resp,
        // Cancellation stays a top-level Error::Cancelled (Go: the SDK's
        // ctx check surfaces context.Canceled through the same wrap).
        Err(HttpError::Cancelled) => return Err(Error::Cancelled),
        Err(e) => return Err(embed_failed(Box::new(e))),
    };

    let status = resp.status().as_u16();
    if status >= 400 {
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let message = parsed
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        return Err(embed_failed(Box::new(GeminiApiError {
            status,
            message,
            retry_after,
        })));
    }

    resp.json().await.map_err(|e| embed_failed(Box::new(e)))
}

/// Decodes the response body per route. Statistics keys differ by surface:
/// the Developer API reports `statistics.tokenCount`, Vertex reports
/// `statistics.token_count` (the SDK's `contentEmbeddingStatisticsFromVertex`
/// reads only the snake_case form), and Vertex embedContent reports
/// `usageMetadata.promptTokenCount` (the SDK synthesizes it into
/// `statistics.tokenCount`).
fn parse_embeddings(route: EmbedRoute, vertex: bool, body: &Value) -> Vec<ParsedEmbedding> {
    match route {
        EmbedRoute::Predict => body
            .get("predictions")
            .and_then(Value::as_array)
            .map(|predictions| {
                predictions
                    .iter()
                    .map(|p| {
                        let emb = p.get("embeddings");
                        ParsedEmbedding {
                            values: values_of(emb),
                            tokens: stat_tokens(emb, "token_count"),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
        EmbedRoute::EmbedContent => {
            // The SDK only populates `embeddings` when `embedding` is present.
            let emb = body.get("embedding");
            if !emb.is_some_and(Value::is_object) {
                return vec![];
            }
            vec![ParsedEmbedding {
                values: values_of(emb),
                tokens: body
                    .pointer("/usageMetadata/promptTokenCount")
                    .and_then(Value::as_f64)
                    .map(|f| f.round() as i64)
                    .unwrap_or(0),
            }]
        }
        EmbedRoute::BatchEmbedContents => body
            .get("embeddings")
            .and_then(Value::as_array)
            .map(|embeddings| {
                embeddings
                    .iter()
                    .map(|e| ParsedEmbedding {
                        values: values_of(Some(e)),
                        tokens: stat_tokens(Some(e), if vertex { "token_count" } else { "tokenCount" }),
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// `content.values` as f64 (Go decodes to float32; JSON numbers here are
/// already exact f64 literals).
fn values_of(emb: Option<&Value>) -> Vec<f64> {
    emb.and_then(|e| e.get("values"))
        .and_then(Value::as_array)
        .map(|vs| vs.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default()
}

/// Go `math.Round(float64(e.Statistics.TokenCount))`; missing statistics
/// contribute 0.
fn stat_tokens(emb: Option<&Value>, key: &str) -> i64 {
    emb.and_then(|e| e.pointer(&format!("/statistics/{key}")))
        .and_then(Value::as_f64)
        .map(|f| f.round() as i64)
        .unwrap_or(0)
}

/// Go `fmt.Errorf("failed to create embeddings: %w", wrapGeminiError(err))`.
///
/// A concrete wrapper struct (not `anyhow::Error::context`, and not a bare
/// `from_boxed`): anyhow's forwarding hides the boxed pointee from the std
/// `source()` chain, so the runtime's retry classification would never see
/// the wrapped `StatusError`. `anyhow::Error::new` on a concrete type keeps
/// every layer downcastable and reproduces Go's `%w` message format.
#[derive(Debug)]
struct EmbedFailed {
    source: BoxError,
}

impl fmt::Display for EmbedFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "failed to create embeddings: {}", self.source)
    }
}

impl StdError for EmbedFailed {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        Some(self.source.as_ref())
    }
}

fn embed_failed(source: BoxError) -> Error {
    Error::Other(anyhow::Error::new(EmbedFailed {
        source: wrap_gemini_error(source),
    }))
}

/// A plain (non-API) error source; `wrapGeminiError` passes these through.
/// (`anyhow::Error` deliberately does not implement `std::error::Error`, so
/// it cannot be boxed into a `BoxError`.)
fn plain(msg: String) -> BoxError {
    #[derive(Debug)]
    struct Msg(String);
    impl fmt::Display for Msg {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.0)
        }
    }
    impl StdError for Msg {}
    Box::new(Msg(msg))
}

/// Go `fmt.Errorf` (plain, unwrapped).
fn other(msg: impl Into<String>) -> Error {
    Error::Other(anyhow::anyhow!(msg.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::gemini::diagnostics::{
        API_SURFACE_GATEWAY, API_SURFACE_GEMINI_API, API_SURFACE_VERTEX_AI,
    };
    use ruagent_support::modelerrors::{find_in_chain, StatusError};
    use std::error::Error as StdError;
    use std::sync::atomic::{AtomicI32, Ordering};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    const BATCH_001: &str = "/v1beta/models/gemini-embedding-001:batchEmbedContents";

    fn opts(pairs: &[(&str, Value)]) -> ProviderOpts {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }

    /// Go `newEmbedClient`: direct Developer API surface, `GOOGLE_API_KEY`
    /// set.
    fn direct(srv: &MockServer, model: &str) -> EmbedTarget {
        EmbedTarget {
            base_url: srv.uri(),
            api_version: "v1beta".to_owned(),
            surface: API_SURFACE_GEMINI_API.to_owned(),
            model: model.to_owned(),
            api_key: Some("test-key".to_owned()),
            bearer: None,
        }
    }

    /// Go `newVertexEmbedClientForModel`: Vertex surface with an explicit
    /// token source (bearer auth), no ADC.
    fn vertex(srv: &MockServer, model: &str) -> EmbedTarget {
        EmbedTarget {
            base_url: srv.uri(),
            api_version: "v1beta1".to_owned(),
            surface: API_SURFACE_VERTEX_AI.to_owned(),
            model: model.to_owned(),
            api_key: None,
            bearer: Some("test-token".to_owned()),
        }
    }

    fn texts(items: &[&str]) -> Vec<String> {
        items.iter().map(|t| (*t).to_owned()).collect()
    }

    async fn server_with(req_path: &str, status: u16, body: &str) -> MockServer {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(req_path))
            .respond_with(
                ResponseTemplate::new(status)
                    .insert_header("content-type", "application/json")
                    .set_body_string(body.to_owned()),
            )
            .mount(&srv)
            .await;
        srv
    }

    fn body_of(r: &Request) -> Value {
        serde_json::from_slice(&r.body).unwrap()
    }

    fn header(r: &Request, k: &str) -> String {
        r.headers
            .get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned()
    }

    /// Go `assert.JSONEq` emulation: deep equality that ignores object key
    /// order.
    fn json_eq(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                x.len() == y.len()
                    && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w)))
            }
            (Value::Array(x), Value::Array(y)) => {
                x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_eq(p, q))
            }
            _ => a == b,
        }
    }

    /// Chain walk through `Error::Other(anyhow)` (runtime `dyn_err` pattern).
    fn dyn_err(err: &Error) -> &(dyn StdError + 'static) {
        match err {
            Error::Other(a) => {
                let e: &(dyn StdError + Send + Sync + 'static) = a.as_ref();
                e
            }
            other => other,
        }
    }

    async fn batch(ctx: &Context, http: &HttpClient, target: &EmbedTarget, o: &ProviderOpts, ts: &[String])
    -> Result<BatchEmbeddingResult, Error> {
        create_batch_embedding(ctx, http, target, o, ts).await
    }

    // Go TestCreateBatchEmbedding_WireShapeAndOrder. The gateway=true row
    // rides with client.rs (the Rust gateway surface is a typed
    // not-supported-yet error for now).
    #[tokio::test]
    async fn create_batch_embedding_wire_shape_and_order() {
        let srv = server_with(
            BATCH_001,
            200,
            r#"{"embeddings":[{"values":[0.1,0.2,0.3]},{"values":[0.4,0.5,0.6]}]}"#,
        )
        .await;
        let target = direct(&srv, "gemini-embedding-001");

        let result = batch(
            &Context::background(),
            &HttpClient::new(),
            &target,
            &opts(&[]),
            &texts(&["first", "second"]),
        )
        .await
        .unwrap();

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].method, "POST");
        assert_eq!(reqs[0].url.path(), BATCH_001);
        assert_eq!(header(&reqs[0], "x-goog-api-key"), "test-key");

        let captured = body_of(&reqs[0]);
        let requests = captured
            .get("requests")
            .and_then(Value::as_array)
            .expect("requests");
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[0].get("model").and_then(Value::as_str),
            Some("models/gemini-embedding-001")
        );
        assert_eq!(
            requests[0]
                .pointer("/content/parts/0/text")
                .and_then(Value::as_str),
            Some("first")
        );
        assert_eq!(
            requests[1]
                .pointer("/content/parts/0/text")
                .and_then(Value::as_str),
            Some("second")
        );
        for req in requests {
            assert!(
                req.get("taskType").is_none(),
                "task_type must not be sent by default"
            );
            assert!(req.get("outputDimensionality").is_none());
        }

        assert_eq!(result.embeddings.len(), 2);
        assert_eq!(result.embeddings[0], vec![0.1, 0.2, 0.3]);
        assert_eq!(result.embeddings[1], vec![0.4, 0.5, 0.6]);
        assert_eq!(result.input_tokens, 0, "Gemini Developer API reports no embedding usage");
        assert_eq!(result.total_tokens, 0);
        assert_eq!(result.cost, 0.0);
    }

    // Go TestCreateBatchEmbedding_OutputDimensionality.
    #[tokio::test]
    async fn create_batch_embedding_output_dimensionality() {
        let srv =
            server_with(BATCH_001, 200, r#"{"embeddings":[{"values":[0.1,0.2]}]}"#).await;
        let target = direct(&srv, "gemini-embedding-001");

        let result = batch(
            &Context::background(),
            &HttpClient::new(),
            &target,
            &opts(&[("output_dimensionality", json!(768))]),
            &texts(&["text"]),
        )
        .await
        .unwrap();
        assert_eq!(result.embeddings.len(), 1);

        let reqs = srv.received_requests().await.unwrap();
        let captured = body_of(&reqs[0]);
        let requests = captured.get("requests").and_then(Value::as_array).unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].get("outputDimensionality").and_then(Value::as_i64),
            Some(768)
        );
    }

    // Go TestCreateBatchEmbedding_InvalidOutputDimensionality. The Go rows
    // prove config validation runs before SDK construction (a panicking
    // clientFn); here the mounted success mock must stay unreceived.
    #[tokio::test]
    async fn create_batch_embedding_invalid_output_dimensionality() {
        for (name, value) in [
            ("zero", json!(0)),
            ("negative", json!(-1)),
            ("string", json!("768")),
            ("float", json!(1.5)),
        ] {
            let srv = server_with(BATCH_001, 200, r#"{"embeddings":[{"values":[0.1]}]}"#).await;
            let target = direct(&srv, "gemini-embedding-001");

            let err = batch(
                &Context::background(),
                &HttpClient::new(),
                &target,
                &opts(&[("output_dimensionality", value)]),
                &texts(&["text"]),
            )
            .await
            .unwrap_err();
            assert!(
                err.to_string().contains("output_dimensionality"),
                "{name}: {err}"
            );
            assert!(
                srv.received_requests().await.unwrap().is_empty(),
                "{name}: invalid config must fail before any request"
            );
        }
    }

    // Go TestCreateBatchEmbedding_UsageFromStatistics.
    #[tokio::test]
    async fn create_batch_embedding_usage_from_statistics() {
        let srv = server_with(
            BATCH_001,
            200,
            r#"{"embeddings":[{"values":[0.1],"statistics":{"tokenCount":3}},{"values":[0.2],"statistics":{"tokenCount":4}}],"metadata":{"billableCharacterCount":42}}"#,
        )
        .await;
        let target = direct(&srv, "gemini-embedding-001");

        let result = batch(
            &Context::background(),
            &HttpClient::new(),
            &target,
            &opts(&[]),
            &texts(&["a", "b"]),
        )
        .await
        .unwrap();
        assert_eq!(result.input_tokens, 7);
        assert_eq!(result.total_tokens, 7);
    }

    // Go TestCreateEmbedding_ReturnsFirstVector.
    #[tokio::test]
    async fn create_embedding_returns_first_vector() {
        let srv = server_with(BATCH_001, 200, r#"{"embeddings":[{"values":[1,2]}]}"#).await;
        let target = direct(&srv, "gemini-embedding-001");

        let result = create_embedding(
            &Context::background(),
            &HttpClient::new(),
            &target,
            &opts(&[]),
            "hello",
        )
        .await
        .unwrap();

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1);
        let captured = body_of(&reqs[0]);
        let requests = captured.get("requests").and_then(Value::as_array).unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0]
                .pointer("/content/parts/0/text")
                .and_then(Value::as_str),
            Some("hello")
        );
        assert_eq!(result.embedding, vec![1.0, 2.0]);
    }

    // Go TestCreateBatchEmbedding_EmptyInputSkipsRequest.
    #[tokio::test]
    async fn create_batch_embedding_empty_input_skips_request() {
        let srv = server_with(BATCH_001, 200, r#"{"embeddings":[{"values":[0.1]}]}"#).await;
        let target = direct(&srv, "gemini-embedding-001");

        let result = batch(
            &Context::background(),
            &HttpClient::new(),
            &target,
            &opts(&[]),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(result, BatchEmbeddingResult::default());
        assert!(result.embeddings.is_empty());
        assert!(srv.received_requests().await.unwrap().is_empty());
    }

    // Go TestCreateBatchEmbedding_CardinalityMismatch.
    #[tokio::test]
    async fn create_batch_embedding_cardinality_mismatch() {
        let srv =
            server_with(BATCH_001, 200, r#"{"embeddings":[{"values":[0.1]}]}"#).await;
        let target = direct(&srv, "gemini-embedding-001");

        let err = batch(
            &Context::background(),
            &HttpClient::new(),
            &target,
            &opts(&[]),
            &texts(&["a", "b"]),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("expected 2 embeddings, got 1"), "{err}");
    }

    // Go TestCreateBatchEmbedding_EmptyVector.
    #[tokio::test]
    async fn create_batch_embedding_empty_vector() {
        let srv =
            server_with(BATCH_001, 200, r#"{"embeddings":[{"values":[0.1]},{}]}"#).await;
        let target = direct(&srv, "gemini-embedding-001");

        let err = batch(
            &Context::background(),
            &HttpClient::new(),
            &target,
            &opts(&[]),
            &texts(&["a", "b"]),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("empty embedding at index 1"), "{err}");
    }

    // Go TestCreateBatchEmbedding_InconsistentDimensions.
    #[tokio::test]
    async fn create_batch_embedding_inconsistent_dimensions() {
        let srv = server_with(
            BATCH_001,
            200,
            r#"{"embeddings":[{"values":[0.1,0.2]},{"values":[0.3,0.4]},{"values":[0.5]}]}"#,
        )
        .await;
        let target = direct(&srv, "gemini-embedding-001");

        let err = batch(
            &Context::background(),
            &HttpClient::new(),
            &target,
            &opts(&[]),
            &texts(&["a", "b", "c"]),
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("inconsistent embedding dimensions: index 0 has 2, index 2 has 1"),
            "{err}"
        );
    }

    // Go TestCreateBatchEmbedding_Embedding2DeveloperAPI.
    #[tokio::test]
    async fn create_batch_embedding_embedding2_developer_api() {
        let srv = server_with(
            "/v1beta/models/gemini-embedding-2:batchEmbedContents",
            200,
            r#"{"embeddings":[{"values":[0.1,0.2]},{"values":[0.3,0.4]}]}"#,
        )
        .await;
        let target = direct(&srv, "gemini-embedding-2");

        let result = batch(
            &Context::background(),
            &HttpClient::new(),
            &target,
            &opts(&[("output_dimensionality", json!(2))]),
            &texts(&["first", "second"]),
        )
        .await
        .unwrap();

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(
            reqs[0].url.path(),
            "/v1beta/models/gemini-embedding-2:batchEmbedContents"
        );
        let captured = body_of(&reqs[0]);
        let requests = captured.get("requests").and_then(Value::as_array).unwrap();
        assert_eq!(requests.len(), 2);
        for (i, text) in ["first", "second"].iter().enumerate() {
            assert_eq!(
                requests[i].get("model").and_then(Value::as_str),
                Some("models/gemini-embedding-2")
            );
            assert_eq!(
                requests[i]
                    .pointer("/content/parts/0/text")
                    .and_then(Value::as_str),
                Some(*text)
            );
            assert_eq!(
                requests[i]
                    .get("outputDimensionality")
                    .and_then(Value::as_i64),
                Some(2)
            );
            assert!(requests[i].get("taskType").is_none());
        }

        assert_eq!(result.embeddings.len(), 2);
        assert_eq!(result.embeddings[0], vec![0.1, 0.2]);
        assert_eq!(result.embeddings[1], vec![0.3, 0.4]);
        assert_eq!(result.input_tokens, 0);
    }

    // Go TestCreateBatchEmbedding_VertexPredict — PORTED WITH THE ACTUAL
    // SDK ROUTING. The Go test expects `:predict` for gemini-embedding-001
    // on Vertex, but the pinned genai v1.81.0 (`tIsVertexEmbedContentModel`:
    // contains "gemini") routes multi-content calls to
    // `:batchEmbedContents`; the Go test is stale against its own pin. The
    // Rust port asserts the real behavior. The `:predict` route itself is
    // covered by vertex_predict_route_for_non_gemini_models below.
    #[tokio::test]
    async fn create_batch_embedding_vertex_gemini001_uses_batch_embed_contents() {
        let req_path =
            "/v1beta1/publishers/google/models/gemini-embedding-001:batchEmbedContents";
        let srv = server_with(
            req_path,
            200,
            r#"{"embeddings":[{"values":[0.1,0.2],"statistics":{"token_count":3,"truncated":false}},{"values":[0.3,0.4],"statistics":{"token_count":4,"truncated":false}}],"metadata":{"billableCharacterCount":11}}"#,
        )
        .await;
        let target = vertex(&srv, "gemini-embedding-001");

        let result = batch(
            &Context::background(),
            &HttpClient::new(),
            &target,
            &opts(&[("output_dimensionality", json!(2))]),
            &texts(&["first", "second"]),
        )
        .await
        .unwrap();

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].url.path(), req_path);
        assert_eq!(header(&reqs[0], "authorization"), "Bearer test-token");
        let captured = body_of(&reqs[0]);
        let requests = captured.get("requests").and_then(Value::as_array).unwrap();
        assert_eq!(requests.len(), 2);
        assert!(captured.get("instances").is_none());
        for (i, text) in ["first", "second"].iter().enumerate() {
            // Vertex batch entries carry no per-entry model (SDK
            // ToVertex sets none) and use embedContentConfig.
            assert!(requests[i].get("model").is_none());
            assert!(json_eq(
                requests[i].get("content").unwrap(),
                &json!({ "role": "user", "parts": [{ "text": text }] })
            ));
            assert_eq!(
                requests[i]
                    .pointer("/embedContentConfig/outputDimensionality")
                    .and_then(Value::as_i64),
                Some(2)
            );
        }

        assert_eq!(result.embeddings.len(), 2);
        assert_eq!(result.embeddings[0], vec![0.1, 0.2]);
        assert_eq!(result.embeddings[1], vec![0.3, 0.4]);
        assert_eq!(result.input_tokens, 7);
        assert_eq!(result.total_tokens, 7);
    }

    // EXTRA (no Go counterpart): the `:predict` route the stale Go test
    // intended — a Vertex model that is neither gemini nor maas.
    #[tokio::test]
    async fn vertex_predict_route_for_non_gemini_models() {
        let req_path = "/v1beta1/publishers/google/models/text-embedding-005:predict";
        let srv = server_with(
            req_path,
            200,
            r#"{"predictions":[{"embeddings":{"values":[0.1,0.2],"statistics":{"token_count":3,"truncated":false}}},{"embeddings":{"values":[0.3,0.4],"statistics":{"token_count":4,"truncated":false}}}],"metadata":{"billableCharacterCount":11}}"#,
        )
        .await;
        let target = vertex(&srv, "text-embedding-005");

        let result = batch(
            &Context::background(),
            &HttpClient::new(),
            &target,
            &opts(&[("output_dimensionality", json!(2))]),
            &texts(&["first", "second"]),
        )
        .await
        .unwrap();

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].url.path(), req_path);
        let captured = body_of(&reqs[0]);
        assert_eq!(
            captured.get("instances"),
            Some(&json!([{"content": "first"}, {"content": "second"}]))
        );
        assert_eq!(
            captured.get("parameters"),
            Some(&json!({"outputDimensionality": 2}))
        );

        assert_eq!(result.embeddings.len(), 2);
        assert_eq!(result.embeddings[0], vec![0.1, 0.2]);
        assert_eq!(result.embeddings[1], vec![0.3, 0.4]);
        assert_eq!(result.input_tokens, 7);
        assert_eq!(result.total_tokens, 7);
    }

    // Go TestCreateBatchEmbedding_VertexEmbedding2SequentialEmbedContent.
    #[tokio::test]
    async fn create_batch_embedding_vertex_embedding2_sequential_embed_content() {
        let srv = MockServer::start().await;
        let req_path = "/v1beta1/publishers/google/models/gemini-embedding-2:embedContent";
        // Sequential distinct responses: first mock serves exactly one
        // request, then the fall-through mock answers the rest.
        Mock::given(method("POST"))
            .and(path(req_path))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"embedding":{"values":[0.1,0.2]},"usageMetadata":{"promptTokenCount":3},"truncated":false}"#,
            ))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&srv)
            .await;
        Mock::given(method("POST"))
            .and(path(req_path))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"embedding":{"values":[0.3,0.4]},"usageMetadata":{"promptTokenCount":4},"truncated":false}"#,
            ))
            .with_priority(2)
            .mount(&srv)
            .await;
        let target = vertex(&srv, "gemini-embedding-2");

        let result = batch(
            &Context::background(),
            &HttpClient::new(),
            &target,
            &opts(&[("output_dimensionality", json!(2))]),
            &texts(&["first", "second"]),
        )
        .await
        .unwrap();

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(
            reqs.len(),
            2,
            "one embedContent request per input, in order"
        );
        for (i, text) in ["first", "second"].iter().enumerate() {
            assert_eq!(reqs[i].url.path(), req_path);
            let body = body_of(&reqs[i]);
            assert!(json_eq(
                body.get("content").unwrap(),
                &json!({ "role": "user", "parts": [{ "text": text }] })
            ));
            assert_eq!(
                body.get("embedContentConfig"),
                Some(&json!({"outputDimensionality": 2}))
            );
            assert!(body.get("instances").is_none());
        }

        assert_eq!(result.embeddings.len(), 2);
        assert_eq!(result.embeddings[0], vec![0.1, 0.2]);
        assert_eq!(result.embeddings[1], vec![0.3, 0.4]);
        assert_eq!(result.input_tokens, 7);
        assert_eq!(result.total_tokens, 7);
    }

    // Go TestCreateBatchEmbedding_429SurfacesAsStatusError.
    #[tokio::test]
    async fn create_batch_embedding_429_surfaces_as_status_error() {
        let srv = server_with(
            BATCH_001,
            429,
            r#"{"error":{"code":429,"message":"Resource has been exhausted","status":"RESOURCE_EXHAUSTED"}}"#,
        )
        .await;
        let target = direct(&srv, "gemini-embedding-001");

        let err = batch(
            &Context::background(),
            &HttpClient::new(),
            &target,
            &opts(&[]),
            &texts(&["hello"]),
        )
        .await
        .unwrap_err();

        let se = find_in_chain::<StatusError>(dyn_err(&err))
            .expect("error must wrap StatusError so the backoff gate can arm");
        assert_eq!(se.status_code, 429);
    }

    // Go TestCreateBatchEmbedding_ContextCancelled. Go asserts
    // `ErrorIs(context.Canceled)` through the wrap; the Rust port keeps
    // cancellation a top-level Error::Cancelled.
    #[tokio::test]
    async fn create_batch_embedding_context_cancelled() {
        let srv =
            server_with(BATCH_001, 200, r#"{"embeddings":[{"values":[0.1]}]}"#).await;
        let target = direct(&srv, "gemini-embedding-001");

        let ctx = Context::background();
        ctx.cancel.cancel();

        let err = batch(&ctx, &HttpClient::new(), &target, &opts(&[]), &texts(&["hello"]))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Cancelled), "{err}");
        assert!(srv.received_requests().await.unwrap().is_empty());
    }

    // Go TestVertexEmbedsOneContentPerRequest.
    #[test]
    fn vertex_embeds_one_content_per_request_table() {
        for (surface, model, want) in [
            (API_SURFACE_VERTEX_AI, "gemini-embedding-2", true),
            (API_SURFACE_VERTEX_AI, "gemini-embedding-001", false),
            (API_SURFACE_VERTEX_AI, "text-embedding-005", false),
            (API_SURFACE_GEMINI_API, "gemini-embedding-2", false),
            (API_SURFACE_GATEWAY, "gemini-embedding-2", false),
        ] {
            assert_eq!(
                vertex_embeds_one_content_per_request(surface, model),
                want,
                "{surface}/{model}"
            );
        }
    }

    // Go TestEmbedEach_OneVectorPerResponse.
    #[tokio::test]
    async fn embed_each_one_vector_per_response() {
        let srv = MockServer::start().await;
        let calls = std::sync::Arc::new(AtomicI32::new(0));
        let counter = std::sync::Arc::clone(&calls);
        Mock::given(method("POST"))
            .and(path(BATCH_001))
            .respond_with(move |_req: &Request| {
                let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
                ResponseTemplate::new(200)
                    .set_body_string(format!(r#"{{"embeddings":[{{"values":[{n}]}}]}}"#))
            })
            .mount(&srv)
            .await;
        let target = direct(&srv, "gemini-embedding-001");

        let embeddings = embed_each(
            &Context::background(),
            &HttpClient::new(),
            &target,
            &texts(&["a", "bb", "ccc"]),
            None,
        )
        .await
        .unwrap();

        assert_eq!(calls.load(Ordering::SeqCst), 3);
        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 3);
        for r in &reqs {
            let captured = body_of(r);
            assert_eq!(
                captured.get("requests").and_then(Value::as_array).unwrap().len(),
                1,
                "one content per request"
            );
        }
        assert_eq!(embeddings.len(), 3);
        assert_eq!(embeddings[0].values, vec![1.0]);
        assert_eq!(embeddings[1].values, vec![2.0]);
        assert_eq!(embeddings[2].values, vec![3.0]);
    }

    // Go TestEmbedEach_RejectsMisalignedResponses. Two vectors then zero
    // would still total two: the per-response check must catch the
    // misalignment instead of silently pairing texts with wrong vectors.
    #[tokio::test]
    async fn embed_each_rejects_misaligned_responses() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(BATCH_001))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"embeddings":[{"values":[1]},{"values":[2]}]}"#,
            ))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&srv)
            .await;
        Mock::given(method("POST"))
            .and(path(BATCH_001))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"embeddings":[]}"#))
            .with_priority(2)
            .mount(&srv)
            .await;
        let target = direct(&srv, "gemini-embedding-001");

        let err = embed_each(
            &Context::background(),
            &HttpClient::new(),
            &target,
            &texts(&["a", "b"]),
            None,
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("expected 1 embedding for input 0, got 2"),
            "{err}"
        );
        assert_eq!(
            srv.received_requests().await.unwrap().len(),
            1,
            "must fail at the offending response"
        );
    }
}