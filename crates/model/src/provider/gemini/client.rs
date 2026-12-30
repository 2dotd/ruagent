//! Port of `pkg/model/provider/gemini/client.go`: client construction
//! (surface detection, credentials, middleware chain), chat-request assembly
//! and the Interactions SSE dispatch, plus the provider/embedding trait
//! impls (Go `embed.go` methods).
//!
//! Deviations from Go:
//! - The genai SDK client (`clientFn`) is replaced by `platform::httpclient`.
//!   Gateway requests rebuild their authenticated transport per call through
//!   `modelsgateway::new_gateway_client`, preserving short-lived tokens.
//! - Go's `CreateChatCompletionStream` opens the SSE stream lazily on the
//!   first `Recv`; the Rust port POSTs eagerly and wraps the body (same
//!   deviation as the anthropic port), so HTTP errors surface from the call
//!   itself instead of the first `Recv`. The SDK's nil-SSE-stream guard
//!   becomes a `text/event-stream` content-type check.
//! - `base.WrapOpenCodeSession` is not ported yet; OpenCode session-header
//!   injection is missing until it lands (tracked in docs/port/model.md).
//! - `adcSupported` is false on every Rust platform (no ADC seam): Vertex
//!   without an explicit token source fails closed, matching the Go js build
//!   (`adc_js_test.go`).
//! - Go's nil-`cfg` guard ("model configuration is required") has no Rust
//!   counterpart: `ModelConfig` is passed by value.
//! - The request-shape debug log renders the shape with `Debug` instead of
//!   Go's flat slog attrs; the fields are the same leak-free set the
//!   diagnostics tests pin.

use std::any::Any;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::chat::Message;
use ruagent_core::provider::{
    BatchEmbeddingProvider, BatchEmbeddingResult, EmbeddingProvider, EmbeddingResult,
    MessageStream, ModelId, Provider, RerankingProvider,
};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};
use ruagent_support::modelerrors::{find_in_chain, StatusError};
use serde_json::Value;

use crate::config::{environment, ModelConfig};
use crate::httpclient::{HttpClient, HttpError, HttpResult, Middleware, Next, RetryPolicy};
use crate::provider::catalog;
use crate::provider::contracts::{Config, ModelProvider, RebuildProviderFn};
use crate::provider::modelsgateway;
use crate::provider::oaistream;
use crate::provider::options::{self, Opt, TokenSource};

use super::diagnostics::{
    new_request_shape, API_SURFACE_GATEWAY, API_SURFACE_GEMINI_API, API_SURFACE_VERTEX_AI,
};
use super::embed::{self, EmbedTarget};
use super::request::{build_chat_request, ChatRequest};
use super::stream::StreamAdapter;
use super::thinking::WarnFlags;
use super::wrap::{wrap_gemini_error, GeminiApiError};

/// Go `geminiAPIVersion`: the Gemini Developer API version. Streamed
/// function call arguments are only available in v1beta; Vertex AI keeps the
/// SDK default.
pub const GEMINI_API_VERSION: &str = "v1beta";

/// genai v1.81.0 defaults (`client.go`), without the trailing slash the wire
/// helpers expect.
const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com";
const DEFAULT_VERTEX_BASE_URL: &str = "https://aiplatform.googleapis.com";

/// Go `Client`.
pub struct Client {
    pub(crate) cfg: Config,
    pub(crate) http: HttpClient,
    /// One of the `diagnostics::API_SURFACE_*` constants. Never exposed to
    /// the model or logged alongside anything provider-supplied.
    pub(crate) api_surface: String,
    /// Resolved endpoint root (SDK `HTTPOptions.BaseURL`), no trailing slash.
    pub(crate) base_url: String,
    /// Resolved version segment: `v1beta` (Developer API) or
    /// `v1beta1/projects/…/locations/…` (Vertex with project/location).
    pub(crate) api_version: String,
    /// Direct-path API key (`x-goog-api-key`); empty on Vertex and gateway.
    pub(crate) api_key: String,
    /// Non-empty when requests route through the Docker models gateway.
    pub(crate) gateway: String,
    /// Go `clampWarnOnce` / `tokenBudgetWarnOnce` /
    /// `unsupportedParamsWarnOnce`.
    pub(crate) warn: WarnFlags,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("gemini::Client")
            .field("model", &self.cfg.model_config.model)
            .field("api_surface", &self.api_surface)
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

/// Go `bearerTokenTransport`: resolves the bearer token on every request.
struct BearerTokenMiddleware(TokenSource);

#[async_trait]
impl Middleware for BearerTokenMiddleware {
    async fn handle(&self, ctx: &Context, mut req: reqwest::Request, next: Next<'_>) -> HttpResult {
        let token = (self.0)(ctx).await.map_err(HttpError::Other)?;
        let value = format!("Bearer {token}")
            .parse()
            .map_err(|e: http::header::InvalidHeaderValue| HttpError::Other(e.to_string()))?;
        req.headers_mut().insert(http::header::AUTHORIZATION, value);
        next.run(ctx, req).await
    }
}

/// Go `strconv.ParseBool`.
fn parse_bool(value: &str) -> bool {
    matches!(value, "1" | "t" | "T" | "TRUE" | "true" | "True")
}

/// Go `cfg.ProviderOpts[name] != nil`: a JSON null counts as absent.
fn provider_opt_present(cfg: &ModelConfig, name: &str) -> bool {
    cfg.provider_opts.get(name).is_some_and(|v| !v.is_null())
}

/// Go `providerOption`: a non-string value is treated as unset.
fn provider_option(cfg: &ModelConfig, name: &str) -> String {
    cfg.provider_opts
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Go `directAPIKey`: resolves the Gemini API key for the direct path — the
/// model's `token_key` when set, otherwise `GOOGLE_API_KEY` or
/// `GEMINI_API_KEY`.
pub(crate) async fn direct_api_key(
    cfg: &ModelConfig,
    env: &dyn environment::Provider,
) -> Result<String> {
    if !cfg.token_key.is_empty() {
        let keys = catalog::token_keys(&cfg.provider, &cfg.token_key);
        for key in &keys {
            if let Some(value) = env.get(key).await.filter(|v| !v.is_empty()) {
                return Ok(value);
            }
        }
        return Err(Error::Provider(format!(
            "{} environment variable is required",
            keys.join(" or ")
        )));
    }
    // Go reads GEMINI_API_KEY first, then GOOGLE_API_KEY: the latter wins
    // when both are set (even when the winner is empty).
    let mut api_key = String::new();
    if let Some(value) = env.get("GEMINI_API_KEY").await {
        api_key = value;
    }
    if let Some(value) = env.get("GOOGLE_API_KEY").await {
        api_key = value;
    }
    if api_key.is_empty() {
        return Err(Error::Provider(
            "GOOGLE_API_KEY or GEMINI_API_KEY environment variable is required".into(),
        ));
    }
    Ok(api_key)
}

/// genai `client.go`: the Vertex default endpoint depends on the location
/// (global, multi-regional, or regional).
/// genai `getBaseURL`: an omitted base URL falls back to the backend's
/// process environment override (read from the OS like the SDK does) before
/// the SDK default.
fn env_base_url(vertex: bool) -> String {
    std::env::var(if vertex {
        "GOOGLE_VERTEX_BASE_URL"
    } else {
        "GOOGLE_GEMINI_BASE_URL"
    })
    .unwrap_or_default()
}

fn vertex_default_base_url(location: &str) -> String {
    match location {
        "global" => DEFAULT_VERTEX_BASE_URL.to_owned(),
        "us" | "eu" => format!("https://aiplatform.{location}.rep.googleapis.com"),
        other => format!("https://{other}-aiplatform.googleapis.com"),
    }
}

impl Client {
    /// Go `NewClient`.
    pub async fn new(
        ctx: &Context,
        cfg: ModelConfig,
        env: Arc<dyn environment::Provider>,
        opts: Vec<Opt>,
    ) -> Result<Self> {
        if cfg.provider != "google" {
            return Err(Error::Provider("model type must be 'google'".into()));
        }
        let global = options::apply(&opts);
        let gateway = global.gateway().to_owned();
        if !gateway.is_empty() {
            modelsgateway::gateway::verify_docker_gateway_auth(Some(&env), &gateway).await?;
            tracing::debug!(model = %cfg.model, "Gemini gateway client created successfully");
            return Ok(Self {
                cfg: Config::new(cfg, global, env, gateway.trim_end_matches('/')),
                http: HttpClient::new(),
                api_surface: API_SURFACE_GATEWAY.to_owned(),
                base_url: gateway.trim_end_matches('/').to_owned(),
                api_version: GEMINI_API_VERSION.to_owned(),
                api_key: String::new(),
                gateway,
                warn: WarnFlags::default(),
            });
        }

        // Determine whether Vertex AI would normally be used, then check
        // whether an HTTP transport wrapper forces a fallback to the
        // Developer API: the Vertex backend relies on ADC-managed HTTP
        // clients that bypass http.RoundTripper, so the wrapper cannot be
        // applied there. With an explicit token source we own the HTTP client
        // and the wrapper applies.
        let use_vertexai_env = parse_bool(
            env.get("GOOGLE_GENAI_USE_VERTEXAI")
                .await
                .as_deref()
                .unwrap_or_default(),
        );
        let want_vertex_ai = provider_opt_present(&cfg, "project")
            || provider_opt_present(&cfg, "location")
            || use_vertexai_env;
        let token_source = global.token_source().cloned();
        let use_vertex_ai =
            want_vertex_ai && (global.transport_wrapper().is_none() || token_source.is_some());

        if want_vertex_ai && !use_vertex_ai {
            tracing::debug!(
                "Vertex AI requested but HTTP transport wrapper is set, falling back to GeminiAPI backend"
            );
        }

        let mut project = String::new();
        let mut location = String::new();
        let mut api_key = String::new();
        if use_vertex_ai
            && (provider_opt_present(&cfg, "project") || provider_opt_present(&cfg, "location"))
        {
            project = environment::expand(&provider_option(&cfg, "project"), env.as_ref())
                .await
                .map_err(|e| Error::Provider(format!("expanding project: {e}")))?;
            if project.is_empty() {
                return Err(Error::Provider("project must be set".into()));
            }
            location = environment::expand(&provider_option(&cfg, "location"), env.as_ref())
                .await
                .map_err(|e| Error::Provider(format!("expanding location: {e}")))?;
            if location.is_empty() {
                return Err(Error::Provider("location must be set".into()));
            }
        } else if use_vertex_ai {
            project = env.get("GOOGLE_CLOUD_PROJECT").await.unwrap_or_default();
            location = env.get("GOOGLE_CLOUD_LOCATION").await.unwrap_or_default();
        } else {
            api_key = direct_api_key(&cfg, env.as_ref()).await?;
        }

        let api_surface = if use_vertex_ai {
            // A nil httpClient means the SDK's ADC-managed client. With an
            // explicit token source we supply our own, authenticated per
            // request below, so no ADC lookup runs.
            if let Some(source) = &token_source {
                // Go probes the token source once at construction; the
                // per-request middleware re-resolves it.
                source(ctx)
                    .await
                    .map_err(|e| Error::Provider(format!("resolving access token: {e}")))?;
            } else {
                // Go desktop falls back to ADC (`adcSupported = true`); every
                // Rust platform fails closed like the Go js build.
                return Err(Error::Provider(
                    "vertex AI requires an explicit token source on this platform: application default credentials are unavailable".into(),
                ));
            }

            // genai `NewClient` validation: Vertex needs project+location
            // unless a custom base URL acts as the proxy.
            let config_sufficient = !project.is_empty() && !location.is_empty();
            // The environment base URL counts as custom too (genai resolves
            // it before this check).
            let has_custom_base = !cfg.base_url.is_empty() || !env_base_url(true).is_empty();
            if location.is_empty() && api_key.is_empty() && !has_custom_base {
                // No location, no API key, no custom base URL → global.
                location = "global".to_owned();
            }
            if !config_sufficient && !has_custom_base {
                return Err(Error::Provider(
                    "project/location or API key must be set when using Vertex AI backend".into(),
                ));
            }
            if has_custom_base && !config_sufficient {
                // The SDK clears partial project/location so the path carries
                // no `projects//locations//` prefix (proxy base URL case).
                project.clear();
                location.clear();
            }
            API_SURFACE_VERTEX_AI.to_owned()
        } else {
            API_SURFACE_GEMINI_API.to_owned()
        };

        // Go `WrapTransport` first, then the bearer transport outermost so
        // the wrapper sees the same authenticated request the other
        // providers' SDK middlewares produce.
        let http = global.wrap_transport(HttpClient::new());
        let http = match (use_vertex_ai, token_source.clone()) {
            (true, Some(source)) => {
                http.with_outer_middleware(Arc::new(BearerTokenMiddleware(source)))
            }
            _ => http,
        };

        let vertex = api_surface == API_SURFACE_VERTEX_AI;
        let env_base = env_base_url(vertex);
        let base_url = if !cfg.base_url.is_empty() {
            cfg.base_url.trim_end_matches('/').to_owned()
        } else if !env_base.is_empty() {
            env_base.trim_end_matches('/').to_owned()
        } else if vertex {
            vertex_default_base_url(&location)
        } else {
            DEFAULT_GEMINI_BASE_URL.to_owned()
        };
        let api_version = if vertex {
            if !project.is_empty() && !location.is_empty() {
                format!("v1beta1/projects/{project}/locations/{location}")
            } else {
                "v1beta1".to_owned()
            }
        } else {
            GEMINI_API_VERSION.to_owned()
        };

        tracing::debug!(model = %cfg.model, "Gemini client created successfully");
        Ok(Self {
            cfg: Config::new(cfg, global, env, base_url.clone()),
            http,
            api_surface,
            base_url,
            api_version,
            api_key,
            gateway: String::new(),
            warn: WarnFlags::default(),
        })
    }

    /// Go `(c *Client).CreateChatCompletionStream`'s request assembly: the
    /// empty-messages guard, the wire body, and the request-shape
    /// diagnostics.
    pub(crate) fn build_request(
        &self,
        messages: &[Message],
        request_tools: &[Tool],
    ) -> Result<ChatRequest> {
        if messages.is_empty() {
            return Err(Error::Provider("at least one message is required".into()));
        }
        let req = build_chat_request(&self.cfg, &self.warn, messages, request_tools)?;
        let shape = new_request_shape(
            self.cfg.model_options.no_thinking(),
            &self.api_surface,
            self.cfg
                .model_config
                .output_capabilities
                .as_ref()
                .and_then(|c| c.image)
                .is_some(),
            req.function_tool_count,
            req.image_output_enabled,
            &req.body,
        );
        tracing::debug!(shape = ?shape, "Gemini request shape");
        Ok(req)
    }

    /// Go `(c *Client).embedConfig` wiring: the resolved wire inputs for the
    /// embedding free functions. The Vertex bearer rides the http chain
    /// (`BearerTokenMiddleware` resolves it per request, mirroring the genai
    /// SDK wrapping `bearerTokenTransport` around every call), so `bearer`
    /// stays `None` here.
    pub(crate) fn embed_target(&self) -> EmbedTarget {
        EmbedTarget {
            base_url: self.base_url.clone(),
            api_version: self.api_version.clone(),
            surface: self.api_surface.clone(),
            model: self.cfg.model_config.model.clone(),
            api_key: (!self.api_key.is_empty()).then(|| self.api_key.clone()),
            bearer: None,
        }
    }

    /// Go `createInteraction`: POST the built body to
    /// `{base_url}/{api_version}/interactions` and adapt the SSE stream.
    /// Retries are disabled at the SDK level — the runtime owns them (Go
    /// comment in `CreateChatCompletionStream`).
    ///
    /// Deviation (docs/port/model.md): Go opens the stream lazily on the
    /// first `Recv`; this port dispatches eagerly, so HTTP errors surface
    /// from the call itself. The SDK's nil-SSE-stream guard becomes a
    /// `text/event-stream` content-type check.
    async fn post_interaction(&self, ctx: &Context, req: &ChatRequest) -> Result<MessageStream> {
        let resp = self
            .send_interaction(ctx, &req.body, "text/event-stream")
            .await?;
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        if !content_type.contains("text/event-stream") {
            return Err(Error::Provider(
                "gemini: expected an event stream response".into(),
            ));
        }

        let events = oaistream::events_from_response(resp);
        let adapter = StreamAdapter::new(
            events,
            self.cfg.model_config.model.clone(),
            self.cfg.track_usage_enabled(),
        );
        Ok(adapter.into_stream())
    }

    /// Sends one Interactions request. Gateway mode rebuilds the transport on
    /// every call so short-lived Docker credentials are refreshed.
    pub(crate) async fn send_interaction(
        &self,
        ctx: &Context,
        body: &Value,
        accept: &str,
    ) -> Result<reqwest::Response> {
        if self.gateway.is_empty() {
            return self
                .send_interaction_to(
                    ctx,
                    body,
                    accept,
                    &self.http,
                    &self.base_url,
                    (&self.api_key, ""),
                )
                .await;
        }

        let connection = modelsgateway::gateway::new_gateway_client(
            Some(Arc::clone(&self.cfg.env)),
            &self.gateway,
            "https://generativelanguage.googleapis.com/",
            "/",
            &self.cfg.model_config,
            Some(&self.cfg.model_options),
            vec![],
        )
        .await?;
        self.send_interaction_to(
            ctx,
            body,
            accept,
            &connection.http_client,
            connection.base_url.trim_end_matches('/'),
            (&connection.auth_token, &connection.auth_token),
        )
        .await
    }

    async fn send_interaction_to(
        &self,
        ctx: &Context,
        body: &Value,
        accept: &str,
        http: &HttpClient,
        base_url: &str,
        auth: (&str, &str),
    ) -> Result<reqwest::Response> {
        let url = format!("{base_url}/{}/interactions", self.api_version);
        let mut rb = http
            .inner()
            .post(&url)
            .header("content-type", "application/json")
            .header("accept", accept);
        let (api_key, bearer_token) = auth;
        if !api_key.is_empty() {
            rb = rb.header("x-goog-api-key", api_key);
        }
        if !bearer_token.is_empty() {
            rb = rb.header("authorization", format!("Bearer {bearer_token}"));
        }
        let built = rb
            .body(serde_json::to_vec(body)?)
            .build()
            .map_err(|e| Error::Provider(e.to_string()))?;

        let resp = match http.send(ctx, built, RetryPolicy::none()).await {
            Ok(resp) => resp,
            Err(HttpError::Cancelled) => return Err(Error::Cancelled),
            Err(e) => return Err(Error::Provider(e.to_string())),
        };
        let status = resp.status().as_u16();
        if status >= 400 {
            return Err(self.api_error(status, resp).await);
        }
        Ok(resp)
    }

    /// Go's non-2xx path in `CreateChatCompletionStream`: the genai SDK
    /// parses the body's `/error/message` and `wrapGeminiError` classifies
    /// it as a `StatusError`. The Rust port reproduces that with
    /// [`wrap_gemini_error`] and converts to [`Error::Status`]; an error
    /// that is not an API error at all stays a plain provider error.
    async fn api_error(&self, status: u16, resp: reqwest::Response) -> Error {
        let retry_after = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let message = parsed
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let wrapped = wrap_gemini_error(Box::new(GeminiApiError {
            status,
            message,
            retry_after,
        }));
        // Same field mapping as `From<StatusError> for Error` (StatusError
        // is not Clone, and the borrowed find result cannot be moved out).
        match find_in_chain::<StatusError>(wrapped.as_ref()) {
            Some(se) => Error::Status {
                status: se.status_code,
                retry_after: (!se.retry_after.is_zero()).then_some(se.retry_after),
                message: se.to_string(),
            },
            None => Error::Provider(wrapped.to_string()),
        }
    }
}

/// Go `Client` implements `contracts.Provider` (embed.go / client.go methods).
#[async_trait]
impl Provider for Client {
    fn base_config_any(&self) -> Option<&dyn std::any::Any> {
        Some(ModelProvider::base_config(self))
    }
    fn id(&self) -> ModelId {
        self.cfg.id()
    }

    // Go asserts these interfaces where embeddings and reranking are
    // consumed; the Gemini client exposes all three.
    fn as_embedding(&self) -> Option<&dyn EmbeddingProvider> {
        Some(self)
    }

    fn as_batch_embedding(&self) -> Option<&dyn BatchEmbeddingProvider> {
        Some(self)
    }

    fn as_reranking(&self) -> Option<&dyn RerankingProvider> {
        Some(self)
    }

    async fn create_chat_completion_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream> {
        let req = self.build_request(messages, tools)?;
        self.post_interaction(ctx, &req).await
    }
}

impl ModelProvider for Client {
    fn base_config(&self) -> &Config {
        &self.cfg
    }

    fn set_dispatch_config(&mut self, cfg: ModelConfig) {
        self.cfg.dispatch_config = Some(cfg);
    }

    fn set_provider_rebuilder(&mut self, rebuild: RebuildProviderFn) {
        self.cfg.rebuild_provider = Some(rebuild);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Go `embed.go` `CreateEmbedding` (method on `*Client`). The free function
/// returns the contracts result type (field-identical to the core one); the
/// conversion keeps both signatures untouched.
#[async_trait]
impl EmbeddingProvider for Client {
    async fn create_embedding(&self, ctx: &Context, text: &str) -> Result<EmbeddingResult> {
        let result = embed::create_embedding(
            ctx,
            &self.http,
            &self.embed_target(),
            &self.cfg.model_config.provider_opts,
            text,
        )
        .await?;
        Ok(EmbeddingResult {
            embedding: result.embedding,
            input_tokens: result.input_tokens,
            total_tokens: result.total_tokens,
            cost: result.cost,
        })
    }
}

/// Go `embed.go` `CreateBatchEmbedding` (method on `*Client`).
#[async_trait]
impl BatchEmbeddingProvider for Client {
    async fn create_batch_embedding(
        &self,
        ctx: &Context,
        texts: &[String],
    ) -> Result<BatchEmbeddingResult> {
        let result = embed::create_batch_embedding(
            ctx,
            &self.http,
            &self.embed_target(),
            &self.cfg.model_config.provider_opts,
            texts,
        )
        .await?;
        Ok(BatchEmbeddingResult {
            embeddings: result.embeddings,
            input_tokens: result.input_tokens,
            total_tokens: result.total_tokens,
            cost: result.cost,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::environment::MapEnvProvider;
    use crate::config::ModelConfigExt;
    use crate::provider::options;
    use ruagent_core::Context;
    use serde_json::json;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
        Arc::new(MapEnvProvider::new(pairs.iter().copied()))
    }

    fn token_source(token: &'static str) -> TokenSource {
        Arc::new(move |_ctx: &Context| Box::pin(async move { Ok::<_, String>(token.to_owned()) }))
    }

    fn mc(token_key: &str, provider_opts: Vec<(&str, Value)>) -> ModelConfig {
        let mut c = ModelConfig::new("google", "gemini-test");
        c.token_key = token_key.to_owned();
        for (key, value) in provider_opts {
            c.provider_opts.insert(key.to_owned(), value);
        }
        c
    }

    // Go `TestDirectAPIKeyCatalogAlternatives`.
    #[tokio::test]
    async fn direct_api_key_catalog_alternatives() {
        let e = env(&[
            ("GEMINI_API_KEY", "alternative-key"),
            ("GOOGLE_GENAI_USE_VERTEXAI", "true"),
        ]);
        // The built-in token key resolves through the catalogue alternatives.
        let cfg = mc("GOOGLE_API_KEY", vec![]);
        assert_eq!(
            direct_api_key(&cfg, e.as_ref()).await.unwrap(),
            "alternative-key"
        );

        // An unknown key has no alternatives.
        let cfg = mc("CUSTOM_KEY", vec![]);
        let err = direct_api_key(&cfg, e.as_ref()).await.unwrap_err();
        assert!(err.to_string().contains("CUSTOM_KEY"), "{err}");

        // The built-in key with nothing set fails.
        let cfg = mc("GOOGLE_API_KEY", vec![]);
        let e2 = env(&[("GOOGLE_GENAI_USE_VERTEXAI", "true")]);
        assert!(direct_api_key(&cfg, e2.as_ref()).await.is_err());
    }

    // Go `TestNewClient_TokenKey`: success rows stream a request and assert
    // the resolved key on the `x-goog-api-key` wire header.
    #[tokio::test]
    async fn new_client_token_key() {
        struct Row {
            name: String,
            token_key: &'static str,
            env: Vec<(&'static str, &'static str)>,
            want_key: Option<&'static str>,
            want_err: Option<&'static str>,
        }
        let mut rows = vec![
            Row {
                name: "token_key wins over the native variable".into(),
                token_key: "OPENCODE_API_KEY",
                env: vec![
                    ("OPENCODE_API_KEY", "opencode-key"),
                    ("GOOGLE_API_KEY", "google-key"),
                ],
                want_key: Some("opencode-key"),
                want_err: None,
            },
            Row {
                name: "documented OpenCode config with only its own variable".into(),
                token_key: "OPENCODE_API_KEY",
                env: vec![("OPENCODE_API_KEY", "opencode-key")],
                want_key: Some("opencode-key"),
                want_err: None,
            },
            Row {
                name: "missing token_key variable names it".into(),
                token_key: "OPENCODE_API_KEY",
                env: vec![("GOOGLE_API_KEY", "google-key")],
                want_key: None,
                want_err: Some("OPENCODE_API_KEY environment variable is required"),
            },
            Row {
                name: "empty token_key variable does not fall back".into(),
                token_key: "OPENCODE_API_KEY",
                env: vec![("OPENCODE_API_KEY", ""), ("GOOGLE_API_KEY", "google-key")],
                want_key: None,
                want_err: Some("OPENCODE_API_KEY environment variable is required"),
            },
            Row {
                name: "no token_key keeps GOOGLE_API_KEY over GEMINI_API_KEY".into(),
                token_key: "",
                env: vec![
                    ("GEMINI_API_KEY", "gemini-key"),
                    ("GOOGLE_API_KEY", "google-key"),
                ],
                want_key: Some("google-key"),
                want_err: None,
            },
            Row {
                name: "no token_key accepts GEMINI_API_KEY alone".into(),
                token_key: "",
                env: vec![("GEMINI_API_KEY", "gemini-key")],
                want_key: Some("gemini-key"),
                want_err: None,
            },
            Row {
                name: "no token_key and no native variable".into(),
                token_key: "",
                env: vec![],
                want_key: None,
                want_err: Some("GOOGLE_API_KEY or GEMINI_API_KEY environment variable is required"),
            },
        ];
        for value in ["false", "False", "FALSE", "0", "", "invalid"] {
            rows.push(Row {
                name: format!("disabled Vertex flag {value}"),
                token_key: "OPENCODE_API_KEY",
                env: vec![
                    ("OPENCODE_API_KEY", "opencode-key"),
                    ("GOOGLE_GENAI_USE_VERTEXAI", value),
                ],
                want_key: Some("opencode-key"),
                want_err: None,
            });
        }
        for row in rows {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_raw("data: [DONE]\n\n", "text/event-stream"),
                )
                .mount(&server)
                .await;
            let mut config = mc(row.token_key, vec![]);
            config.base_url = server.uri();
            let client = Client::new(&Context::background(), config, env(&row.env), vec![]).await;
            match (&row.want_key, &row.want_err) {
                (Some(want), None) => {
                    let client = client.unwrap_or_else(|e| panic!("{}: {e}", row.name));
                    assert_eq!(client.api_key, *want, "{}", row.name);
                    let stream = client
                        .create_chat_completion_stream(
                            &Context::background(),
                            &[Message {
                                role: ruagent_core::chat::MessageRole::User,
                                content: "hello".into(),
                                ..Default::default()
                            }],
                            &[],
                        )
                        .await
                        .unwrap_or_else(|e| panic!("{}: {e}", row.name));
                    drop(stream);
                    let requests = server.received_requests().await.unwrap();
                    assert_eq!(requests.len(), 1, "{}", row.name);
                    assert_eq!(
                        requests[0]
                            .headers
                            .get("x-goog-api-key")
                            .and_then(|value| value.to_str().ok()),
                        Some(*want),
                        "{}",
                        row.name
                    );
                }
                (None, Some(want)) => {
                    let err = client.unwrap_err();
                    assert_eq!(err.to_string(), format!("provider: {want}"), "{}", row.name);
                    assert!(server.received_requests().await.unwrap().is_empty());
                }
                _ => unreachable!("row {:#?}", row.name),
            }
        }
    }

    // Go `TestNewClient_VertexAIFlag`.
    #[tokio::test]
    async fn new_client_vertex_ai_flag() {
        let rows = [
            ("true", vec![]),
            ("TRUE", vec![]),
            ("1", vec![]),
            (
                "false",
                vec![
                    ("project", json!("test-project")),
                    ("location", json!("us-central1")),
                ],
            ),
        ];
        for (flag, opts) in rows {
            let mut cfg = ModelConfig::new("google", "gemini-4-neon");
            for (key, value) in opts {
                cfg.provider_opts.insert(key.to_owned(), value);
            }
            let client = Client::new(
                &Context::background(),
                cfg,
                env(&[
                    ("GOOGLE_GENAI_USE_VERTEXAI", flag),
                    ("GOOGLE_CLOUD_PROJECT", "test-project"),
                    ("GOOGLE_CLOUD_LOCATION", "us-central1"),
                ]),
                vec![options::with_token_source(token_source("test-token"))],
            )
            .await
            .unwrap();
            assert_eq!(client.api_surface, API_SURFACE_VERTEX_AI, "flag {flag}");
        }
    }

    // Go `TestNewClient_VertexAIWithoutTokenSourceFailsClosed`
    // (adc_js_test.go). Every Rust platform behaves like the Go js build: no
    // ADC seam, so Vertex without an explicit token source fails closed. Go's
    // `GOOGLE_APPLICATION_CREDENTIALS` setenv has no effect here — the
    // MapEnvProvider never reads the process environment.
    #[tokio::test]
    async fn new_client_vertex_ai_without_token_source_fails_closed() {
        // Row 1: project and location in provider_opts.
        let mut cfg = ModelConfig::new("google", "gemini-3.8-flash");
        cfg.provider_opts
            .insert("project".to_owned(), json!("test-project"));
        cfg.provider_opts
            .insert("location".to_owned(), json!("us-central1"));
        let err = Client::new(&Context::background(), cfg, env(&[]), vec![])
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("requires an explicit token source"),
            "{err}"
        );
        assert!(!err.to_string().contains("credentials.json"), "{err}");

        // Row 2: GOOGLE_GENAI_USE_VERTEXAI with project/location from env.
        let cfg = ModelConfig::new("google", "gemini-3.8-flash");
        let err = Client::new(
            &Context::background(),
            cfg,
            env(&[
                ("GOOGLE_GENAI_USE_VERTEXAI", "1"),
                ("GOOGLE_CLOUD_PROJECT", "test-project"),
                ("GOOGLE_CLOUD_LOCATION", "us-central1"),
            ]),
            vec![],
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("requires an explicit token source"),
            "{err}"
        );
        assert!(!err.to_string().contains("credentials.json"), "{err}");
    }
}

/// Wire-level client tests (Go `streaming_test.go`, `wrap_transport_test.go`,
/// `service_tier_test.go` wire rows, `url_context_test.go`, `audio_test.go`).
///
/// Deviations (docs/port/model.md):
/// - Go opens the stream lazily on the first `Recv`; this port dispatches
///   eagerly, so `HTTPErrorIsClassified` asserts the call itself fails.
#[cfg(test)]
mod wire_tests {
    use std::sync::atomic::{AtomicI32, AtomicI64, Ordering};
    use std::time::Duration;

    use futures::StreamExt;
    use ruagent_core::chat::{
        Document, DocumentSource, FinishReason, MessagePart, MessagePartType, MessageRole,
        MessageStreamResponse,
    };
    use ruagent_core::tools::{FunctionCall, ToolCall};
    use serde_json::json;
    use wiremock::matchers::{body_string_contains, method};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    use super::super::stream::tests::{
        arguments_delta_event, b64, format_sse, function_call_start, interaction_completed,
        interaction_created, json_eq, last_finish, merge_tool_calls, parse_json, step_delta,
        step_start, step_stop, text_response_events, SseEvent,
    };
    use super::*;
    use crate::config::environment::MapEnvProvider;
    use crate::config::{CapabilitiesConfig, ModelConfigExt};

    /// Go `geminiCountingTransport`: counts the requests that pass through
    /// the transport wrapper.
    struct CountingMiddleware(Arc<AtomicI64>);

    #[async_trait]
    impl Middleware for CountingMiddleware {
        async fn handle(&self, ctx: &Context, req: reqwest::Request, next: Next<'_>) -> HttpResult {
            self.0.fetch_add(1, Ordering::SeqCst);
            next.run(ctx, req).await
        }
    }

    fn env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
        Arc::new(MapEnvProvider::new(pairs.iter().copied()))
    }

    fn fixed_token_source(token: &'static str) -> TokenSource {
        Arc::new(move |_ctx: &Context| Box::pin(async move { Ok::<_, String>(token.to_owned()) }))
    }

    fn user_msg(text: &str) -> Message {
        Message {
            role: MessageRole::User,
            content: text.to_owned(),
            ..Default::default()
        }
    }

    /// `set_body_string` would clobber the content type with `text/plain`,
    /// so the mime rides `set_body_raw`.
    fn sse(events: &[SseEvent]) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_raw(format_sse(events), "text/event-stream")
    }

    /// Go `drainStream`.
    async fn drain(stream: MessageStream) -> Vec<MessageStreamResponse> {
        stream.map(|r| r.unwrap()).collect().await
    }

    async fn requests(srv: &MockServer) -> Vec<Request> {
        srv.received_requests().await.unwrap()
    }

    /// Go `decodeInteractionRequest` (the fields tests inspect).
    fn body_of(req: &Request) -> Value {
        serde_json::from_slice(&req.body).expect("request body is JSON")
    }

    /// Go `newStreamingTestClient` (direct surface only).
    async fn streaming_client(srv: &MockServer, opts: Vec<Opt>) -> Client {
        let mut cfg = ModelConfig::new("google", "gemini-3.8-flash");
        cfg.base_url = srv.uri();
        Client::new(
            &Context::background(),
            cfg,
            env(&[("GOOGLE_API_KEY", "test-key")]),
            opts,
        )
        .await
        .unwrap()
    }

    /// Go `TestCreateChatCompletionStream_Keepalive`, direct row. The
    /// keepalive frames are ignored as unknown events by the adapter.
    #[tokio::test]
    async fn create_chat_completion_stream_keepalive() {
        let srv = MockServer::start().await;
        let events = [
            step_start(0, json!({"type": "model_output"})),
            step_delta(0, json!({"type": "text", "text": "hello"})),
            step_delta(0, json!({"type": "text", "text": " world"})),
            interaction_completed(
                "completed",
                Some(json!({"total_input_tokens": 2, "total_output_tokens": 3})),
            ),
        ];
        let keepalive = "event: keepalive\ndata: {}\n\n";
        let mut body = String::from(keepalive);
        for event in &events {
            body.push_str(keepalive);
            body.push_str(&format!(
                "event: {}\ndata: {}\n\n",
                event["event_type"],
                serde_json::to_string(event).expect("event marshals")
            ));
        }
        body.push_str(keepalive);
        body.push_str("data: [DONE]\n\n");
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(body, "text/event-stream"))
            .mount(&srv)
            .await;

        let client = streaming_client(&srv, vec![]).await;
        let responses = drain(
            client
                .create_chat_completion_stream(&Context::background(), &[user_msg("hello")], &[])
                .await
                .unwrap(),
        )
        .await;

        // Keepalive frames are dropped by the gateway filter, or ignored as
        // unknown events on the direct path.
        assert_eq!(responses.len(), 3);
        for (i, text) in ["hello", " world"].into_iter().enumerate() {
            assert_eq!(responses[i].choices.len(), 1);
            assert_eq!(responses[i].choices[0].delta.content, text);
            assert!(responses[i].choices[0].finish_reason.is_none());
        }
        assert_eq!(responses[2].choices.len(), 1);
        assert_eq!(
            responses[2].choices[0].finish_reason,
            Some(FinishReason::Stop)
        );
        let usage = responses[2].usage.as_ref().expect("usage");
        assert_eq!(usage.input_tokens, 2);
        assert_eq!(usage.output_tokens, 3);

        // Go TestNewClient_TokenKey success rows: the resolved direct key
        // rides the wire as x-goog-api-key.
        let reqs = requests(&srv).await;
        assert_eq!(reqs.len(), 1);
        assert_eq!(
            reqs[0].headers.get("x-goog-api-key"),
            Some(&"test-key".parse().unwrap())
        );
    }

    /// Go `TestCreateChatCompletionStream_ToolCallReplay`, direct row: two
    /// function calls with incremental arguments, replayed after a session
    /// round trip with out-of-order tool results.
    #[tokio::test]
    async fn create_chat_completion_stream_tool_call_replay() {
        let srv = MockServer::start().await;
        let signature = b"tool-call-signature".to_vec();

        // wiremock matches in mount order at equal priority: the replay
        // response goes first, keyed on the function_result entries only the
        // replayed request carries.
        Mock::given(method("POST"))
            .and(body_string_contains("function_result"))
            .respond_with(sse(&text_response_events("done")))
            .mount(&srv)
            .await;
        let first_events = vec![
            interaction_created(),
            step_start(0, json!({"type": "thought", "signature": b64(&signature)})),
            step_stop(0),
            step_start(1, json!({"type": "model_output"})),
            step_delta(
                1,
                json!({"type": "text", "text": "Looking up both cities."}),
            ),
            step_stop(1),
            function_call_start(2, "provider-1", "lookup", Some(json!({}))),
            // NOTE: `r#"{"city":""#` — the doubled trailing quote is part of
            // the fragment; a single quote would close the raw string.
            arguments_delta_event(2, r#"{"city":""#),
            arguments_delta_event(2, r#"Paris"}"#),
            step_stop(2),
            function_call_start(3, "provider-2", "lookup", Some(json!({}))),
            arguments_delta_event(3, r#"{"city":"London"}"#),
            step_stop(3),
            interaction_completed("requires_action", None),
        ];
        Mock::given(method("POST"))
            .respond_with(sse(&first_events))
            .mount(&srv)
            .await;

        let client = streaming_client(&srv, vec![]).await;
        let lookup = Tool {
            name: "lookup".to_owned(),
            parameters: json!({"type": "object", "properties": {"city": {"type": "string"}}}),
            ..Default::default()
        };

        let messages = vec![user_msg("Look up Paris and London")];
        let responses = drain(
            client
                .create_chat_completion_stream(
                    &Context::background(),
                    &messages,
                    std::slice::from_ref(&lookup),
                )
                .await
                .unwrap(),
        )
        .await;

        let reqs = requests(&srv).await;
        assert_eq!(reqs.len(), 1);
        let first = body_of(&reqs[0]);
        assert_eq!(
            first["generation_config"]["stream_function_call_arguments"],
            json!(true)
        );

        let mut assistant = Message {
            role: MessageRole::Assistant,
            ..Default::default()
        };
        for resp in &responses {
            let delta = &resp.choices[0].delta;
            assistant.content.push_str(&delta.content);
            if !delta.thinking_signature.is_empty() {
                assistant.thinking_signature = delta.thinking_signature.clone();
            }
        }
        let calls = merge_tool_calls(&responses);
        assert_eq!(calls.len(), 2);
        for (i, call) in calls.iter().enumerate() {
            assert_eq!(call["provider_id"], format!("provider-{}", i + 1));
            assistant.tool_calls.push(ToolCall {
                id: call["id"].clone(),
                kind: "function".to_owned(),
                provider_id: call["provider_id"].clone(),
                function: FunctionCall {
                    name: call["name"].clone(),
                    arguments: call["arguments"].clone(),
                },
            });
        }
        assert!(json_eq(
            &parse_json(r#"{"city":"Paris"}"#),
            &parse_json(&calls[0]["arguments"])
        ));
        assert!(json_eq(
            &parse_json(r#"{"city":"London"}"#),
            &parse_json(&calls[1]["arguments"])
        ));
        assert_eq!(
            last_finish(&responses),
            Some(&FinishReason::ToolCalls),
            "the replay turn ends with tool calls"
        );

        // Out-of-order tool results, in a session-JSON-shaped replay.
        let mut replayed = messages.clone();
        replayed.push(assistant.clone());
        replayed.push(Message {
            role: MessageRole::Tool,
            tool_call_id: assistant.tool_calls[1].id.clone(),
            content: "London result".to_owned(),
            ..Default::default()
        });
        replayed.push(Message {
            role: MessageRole::Tool,
            tool_call_id: assistant.tool_calls[0].id.clone(),
            content: "Paris result".to_owned(),
            ..Default::default()
        });
        drain(
            client
                .create_chat_completion_stream(&Context::background(), &replayed, &[lookup])
                .await
                .unwrap(),
        )
        .await;

        let reqs = requests(&srv).await;
        assert_eq!(reqs.len(), 2);
        let replayed_body = body_of(&reqs[1]);
        let want_input = json!([
            {"type": "user_input", "content": [{"type": "text", "text": "Look up Paris and London"}]},
            {"type": "thought", "signature": b64(&signature)},
            {"type": "model_output", "content": [{"type": "text", "text": "Looking up both cities."}]},
            {"type": "function_call", "id": "provider-1", "name": "lookup", "arguments": {"city": "Paris"}},
            {"type": "function_call", "id": "provider-2", "name": "lookup", "arguments": {"city": "London"}},
            {"type": "function_result", "call_id": "provider-1", "name": "lookup", "result": "Paris result"},
            {"type": "function_result", "call_id": "provider-2", "name": "lookup", "result": "London result"},
        ]);
        assert!(
            json_eq(&want_input, &replayed_body["input"]),
            "replayed input: {}",
            replayed_body["input"]
        );
    }

    /// Go `TestCreateChatCompletionStream_HTTPErrorIsClassified`. Deviation:
    /// Go's "the request is sent on the first Recv" becomes the eager call
    /// itself failing.
    #[tokio::test]
    async fn create_chat_completion_stream_http_error_is_classified() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(429)
                    .insert_header("content-type", "application/json")
                    .insert_header("retry-after", "7")
                    .set_body_string(
                        r#"{"error":{"code":"RESOURCE_EXHAUSTED","message":"quota exceeded"}}"#,
                    ),
            )
            .mount(&srv)
            .await;

        let client = streaming_client(&srv, vec![]).await;
        // MessageStream has no Debug, so unwrap_err is unavailable.
        let err = match client
            .create_chat_completion_stream(&Context::background(), &[user_msg("hello")], &[])
            .await
        {
            Err(err) => err,
            Ok(stream) => {
                drop(stream);
                panic!("expected the eager dispatch to fail");
            }
        };
        match err {
            Error::Status {
                status,
                retry_after,
                ref message,
            } => {
                assert_eq!(status, 429);
                assert_eq!(retry_after, Some(Duration::from_secs(7)));
                assert!(message.contains("quota exceeded"), "{message}");
            }
            other => panic!("expected Error::Status, got {other:?}"),
        }
    }

    /// Go `TestCreateChatCompletionStream_APIVersion`, direct row: streamed
    /// function call arguments are only accepted by the v1beta Developer API.
    #[tokio::test]
    async fn create_chat_completion_stream_api_version_direct() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(sse(&text_response_events("hi")))
            .mount(&srv)
            .await;
        let client = streaming_client(&srv, vec![]).await;
        drain(
            client
                .create_chat_completion_stream(&Context::background(), &[user_msg("hi")], &[])
                .await
                .unwrap(),
        )
        .await;
        let reqs = requests(&srv).await;
        assert_eq!(reqs[0].url.path(), "/v1beta/interactions");
    }

    /// Go `TestCreateChatCompletionStream_APIVersion`, Vertex row: Vertex AI
    /// keeps its own version (`v1beta1` without project/location).
    #[tokio::test]
    async fn create_chat_completion_stream_api_version_vertex() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(sse(&text_response_events("hi")))
            .mount(&srv)
            .await;
        let mut cfg = ModelConfig::new("google", "gemini-4-neon");
        cfg.base_url = srv.uri();
        let client = Client::new(
            &Context::background(),
            cfg,
            env(&[("GOOGLE_GENAI_USE_VERTEXAI", "1")]),
            vec![options::with_token_source(fixed_token_source("test-token"))],
        )
        .await
        .unwrap();
        assert_eq!(client.api_surface, API_SURFACE_VERTEX_AI);
        drain(
            client
                .create_chat_completion_stream(&Context::background(), &[user_msg("hi")], &[])
                .await
                .unwrap(),
        )
        .await;
        let reqs = requests(&srv).await;
        assert_eq!(reqs[0].url.path(), "/v1beta1/interactions");
    }

    /// Go `TestNewClient_TransportWrapperInvokedDirectPath`.
    #[tokio::test]
    async fn new_client_transport_wrapper_invoked_direct_path() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(sse(&text_response_events("hi")))
            .mount(&srv)
            .await;
        let calls = Arc::new(AtomicI64::new(0));
        let mut cfg = ModelConfig::new("google", "gemini-3.8-flash");
        cfg.base_url = srv.uri();
        let client = Client::new(
            &Context::background(),
            cfg,
            env(&[("GOOGLE_API_KEY", "test-key")]),
            vec![options::with_http_transport_wrapper(Arc::new(
                CountingMiddleware(Arc::clone(&calls)),
            ))],
        )
        .await
        .unwrap();
        drain(
            client
                .create_chat_completion_stream(&Context::background(), &[user_msg("hello")], &[])
                .await
                .unwrap(),
        )
        .await;
        assert!(
            calls.load(Ordering::SeqCst) > 0,
            "transport wrapper should have been called at least once"
        );
    }

    /// Go `TestNewClient_TransportWrapperInvokedGatewayPath`.
    #[tokio::test]
    async fn new_client_transport_wrapper_invoked_gateway_path() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(sse(&text_response_events("hi")))
            .mount(&srv)
            .await;
        let calls = Arc::new(AtomicI64::new(0));
        let cfg = ModelConfig::new("google", "gemini-3.8-flash");
        let client = Client::new(
            &Context::background(),
            cfg,
            env(&[]),
            vec![
                options::with_gateway(srv.uri()),
                options::with_http_transport_wrapper(Arc::new(CountingMiddleware(Arc::clone(
                    &calls,
                )))),
            ],
        )
        .await
        .unwrap();
        assert_eq!(client.api_surface, API_SURFACE_GATEWAY);
        drain(
            client
                .create_chat_completion_stream(&Context::background(), &[user_msg("hello")], &[])
                .await
                .unwrap(),
        )
        .await;
        assert!(
            calls.load(Ordering::SeqCst) > 0,
            "transport wrapper should have been called on the gateway path"
        );
    }

    /// Go `TestNewClient_TransportWrapperVertexAIFallsBackToGeminiAPI`:
    /// project/location configured but a transport wrapper also set → the
    /// client falls back to the Developer API surface so the wrapper applies.
    #[tokio::test]
    async fn new_client_transport_wrapper_vertex_ai_falls_back_to_gemini_api() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(sse(&text_response_events("hi")))
            .mount(&srv)
            .await;
        let calls = Arc::new(AtomicI64::new(0));
        let mut cfg = ModelConfig::new("google", "gemini-3.8-flash");
        cfg.base_url = srv.uri();
        cfg.provider_opts
            .insert("project".to_owned(), json!("test-project"));
        cfg.provider_opts
            .insert("location".to_owned(), json!("us-central1"));
        let client = Client::new(
            &Context::background(),
            cfg,
            // GOOGLE_API_KEY is required for the GeminiAPI fallback path.
            env(&[("GOOGLE_API_KEY", "test-key")]),
            vec![options::with_http_transport_wrapper(Arc::new(
                CountingMiddleware(Arc::clone(&calls)),
            ))],
        )
        .await
        .unwrap();
        assert_eq!(
            client.api_surface, API_SURFACE_GEMINI_API,
            "the wrapper forces the fallback"
        );
        drain(
            client
                .create_chat_completion_stream(&Context::background(), &[user_msg("hello")], &[])
                .await
                .unwrap(),
        )
        .await;
        assert!(
            calls.load(Ordering::SeqCst) > 0,
            "transport wrapper should have been called at least once (GeminiAPI fallback)"
        );
    }

    /// Go `TestNewClient_VertexAIExplicitTokenSource`: with an explicit token
    /// source, Vertex AI stays the backend even with a transport wrapper; the
    /// token is probed once at construction and re-resolved per request.
    #[tokio::test]
    async fn new_client_vertex_ai_explicit_token_source() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(sse(&text_response_events("hi")))
            .mount(&srv)
            .await;

        let counter = Arc::new(AtomicI32::new(0));
        let token_source: TokenSource = {
            let counter = Arc::clone(&counter);
            Arc::new(move |_ctx: &Context| {
                let counter = Arc::clone(&counter);
                Box::pin(async move {
                    let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
                    Ok::<_, String>(format!("token-{n}"))
                })
            })
        };
        let calls = Arc::new(AtomicI64::new(0));
        let mut cfg = ModelConfig::new("google", "gemini-3.8-flash");
        cfg.base_url = srv.uri();
        cfg.provider_opts
            .insert("project".to_owned(), json!("test-project"));
        cfg.provider_opts
            .insert("location".to_owned(), json!("us-central1"));
        let client = Client::new(
            &Context::background(),
            cfg,
            env(&[]),
            vec![
                options::with_token_source(token_source),
                options::with_http_transport_wrapper(Arc::new(CountingMiddleware(Arc::clone(
                    &calls,
                )))),
            ],
        )
        .await
        .unwrap();
        assert_eq!(client.api_surface, API_SURFACE_VERTEX_AI);
        assert_eq!(
            counter.load(Ordering::SeqCst),
            1,
            "the token is checked once at construction"
        );

        for _ in 0..2 {
            drain(
                client
                    .create_chat_completion_stream(
                        &Context::background(),
                        &[user_msg("hello")],
                        &[],
                    )
                    .await
                    .unwrap(),
            )
            .await;
        }

        let reqs = requests(&srv).await;
        assert_eq!(reqs.len(), 2);
        for (i, req) in reqs.iter().enumerate() {
            assert_eq!(
                req.url.path(),
                "/v1beta1/projects/test-project/locations/us-central1/interactions"
            );
            assert_eq!(
                req.headers.get("authorization"),
                Some(&format!("Bearer token-{}", i + 2).parse().unwrap())
            );
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "transport wrapper applies on the Vertex AI path"
        );
    }

    /// Go `TestNewClient_VertexAIExplicitTokenSourceFailsFast`.
    #[tokio::test]
    async fn new_client_vertex_ai_explicit_token_source_fails_fast() {
        let failing: TokenSource = Arc::new(|_ctx: &Context| {
            Box::pin(async { Err::<String, String>("no token".to_owned()) })
        });
        let mut cfg = ModelConfig::new("google", "gemini-3.8-flash");
        cfg.provider_opts
            .insert("project".to_owned(), json!("test-project"));
        cfg.provider_opts
            .insert("location".to_owned(), json!("us-central1"));
        let err = Client::new(
            &Context::background(),
            cfg,
            env(&[]),
            vec![options::with_token_source(failing)],
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("resolving access token: no token"),
            "{err}"
        );
    }

    /// Go `TestCreateChatCompletionStream_ServiceTierOnWire`, all three
    /// Google surfaces. The tier rides the top-level body key, never nested
    /// under `generation_config`.
    #[tokio::test]
    async fn create_chat_completion_stream_service_tier_on_wire() {
        let tiers: [(&str, Value, &str); 6] = [
            ("omitted", Value::Null, ""),
            ("empty", json!(""), ""),
            ("flex", json!("flex"), "flex"),
            ("priority", json!("priority"), "priority"),
            ("future tier", json!("turbo"), "turbo"),
            ("malformed", json!(42), ""),
        ];
        for surface in ["direct", "gateway", "vertex"] {
            for (name, opts, want) in tiers.iter() {
                let srv = MockServer::start().await;
                Mock::given(method("POST"))
                    .respond_with(sse(&text_response_events("hi")))
                    .mount(&srv)
                    .await;
                let mut cfg = ModelConfig::new("google", "gemini-4-neon");
                cfg.base_url = srv.uri();
                if *name != "omitted" {
                    cfg.provider_opts
                        .insert("service_tier".to_owned(), (*opts).clone());
                }
                let client = match surface {
                    "direct" => Client::new(
                        &Context::background(),
                        cfg,
                        env(&[("GOOGLE_API_KEY", "test-key")]),
                        vec![],
                    )
                    .await
                    .unwrap(),
                    "gateway" => {
                        cfg.base_url.clear();
                        Client::new(
                            &Context::background(),
                            cfg,
                            env(&[]),
                            vec![options::with_gateway(srv.uri())],
                        )
                        .await
                        .unwrap()
                    }
                    "vertex" => Client::new(
                        &Context::background(),
                        cfg,
                        env(&[("GOOGLE_GENAI_USE_VERTEXAI", "1")]),
                        vec![options::with_token_source(fixed_token_source("test-token"))],
                    )
                    .await
                    .unwrap(),
                    _ => unreachable!(),
                };
                drain(
                    client
                        .create_chat_completion_stream(
                            &Context::background(),
                            &[user_msg("hello")],
                            &[],
                        )
                        .await
                        .unwrap(),
                )
                .await;

                let reqs = requests(&srv).await;
                assert_eq!(reqs.len(), 1, "{surface}/{name}");
                let body = body_of(&reqs[0]);
                if let Some(config) = body.get("generation_config") {
                    assert!(
                        config.get("service_tier").is_none(),
                        "service_tier must not be nested under generation_config ({surface}/{name})"
                    );
                }
                let present = body.get("service_tier").is_some();
                let got = body
                    .get("service_tier")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                assert_eq!(
                    present,
                    !want.is_empty(),
                    "service_tier presence {surface}/{name}"
                );
                assert_eq!(got, *want, "{surface}/{name}");
            }
        }
    }

    /// Go `TestRerank_ServiceTierOnWire`, all three Google surfaces.
    #[tokio::test]
    async fn rerank_service_tier_on_wire() {
        for surface in ["direct", "gateway", "vertex"] {
            let srv = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "id": "interaction-1",
                    "status": "completed",
                    "steps": [{
                        "type": "model_output",
                        "content": [{"type": "text", "text": "{\"scores\":[1]}"}]
                    }]
                })))
                .mount(&srv)
                .await;
            let mut cfg = ModelConfig::new("google", "gemini-4-neon");
            cfg.base_url = srv.uri();
            cfg.provider_opts
                .insert("service_tier".to_owned(), json!("flex"));
            let client = match surface {
                "direct" => Client::new(
                    &Context::background(),
                    cfg,
                    env(&[("GOOGLE_API_KEY", "test-key")]),
                    vec![],
                )
                .await
                .unwrap(),
                "gateway" => {
                    cfg.base_url.clear();
                    Client::new(
                        &Context::background(),
                        cfg,
                        env(&[]),
                        vec![options::with_gateway(srv.uri())],
                    )
                    .await
                    .unwrap()
                }
                "vertex" => Client::new(
                    &Context::background(),
                    cfg,
                    env(&[("GOOGLE_GENAI_USE_VERTEXAI", "1")]),
                    vec![options::with_token_source(fixed_token_source("test-token"))],
                )
                .await
                .unwrap(),
                _ => unreachable!(),
            };

            let scores = client
                .rerank(
                    &Context::background(),
                    "query",
                    &[ruagent_core::provider::Document {
                        content: "doc1".into(),
                        ..Default::default()
                    }],
                    "",
                )
                .await
                .unwrap();
            assert_eq!(scores, vec![1.0], "{surface}");

            let reqs = requests(&srv).await;
            assert_eq!(reqs.len(), 1, "{surface}");
            let body = body_of(&reqs[0]);
            assert_eq!(body.get("service_tier"), Some(&json!("flex")), "{surface}");
            assert!(
                body["generation_config"].get("service_tier").is_none(),
                "{surface}"
            );
        }
    }

    /// Go `TestURLContext`, all three Google surfaces. The
    /// `url_context`/`google_search` built-ins ride the tools array; a request
    /// with built-ins never sets `stream_function_call_arguments`.
    #[tokio::test]
    async fn url_context_tool_shapes_on_wire() {
        type UrlCase = (&'static str, Vec<(&'static str, Value)>, bool, bool, bool);
        let cases: [UrlCase; 6] = [
            ("unset", vec![], false, false, false),
            (
                "disabled",
                vec![("url_context", json!(false))],
                false,
                false,
                false,
            ),
            (
                "string ignored",
                vec![("url_context", json!("true"))],
                false,
                false,
                false,
            ),
            (
                "null ignored",
                vec![("url_context", Value::Null)],
                false,
                false,
                false,
            ),
            (
                "enabled",
                vec![("url_context", json!(true))],
                true,
                false,
                false,
            ),
            (
                "search and custom tools",
                vec![("url_context", json!(true)), ("google_search", json!(true))],
                true,
                true,
                true,
            ),
        ];
        for surface in ["direct", "gateway", "vertex"] {
            for (name, opts, want_url, want_search, want_custom) in cases.iter() {
                let srv = MockServer::start().await;
                Mock::given(method("POST"))
                    .respond_with(sse(&text_response_events("hi")))
                    .mount(&srv)
                    .await;
                let mut cfg = ModelConfig::new("google", "gemini-3.8-flash");
                cfg.base_url = srv.uri();
                for (key, value) in opts {
                    cfg.provider_opts
                        .insert((*key).to_owned(), (*value).clone());
                }
                let client = match surface {
                    "direct" => Client::new(
                        &Context::background(),
                        cfg,
                        env(&[("GOOGLE_API_KEY", "test-key")]),
                        vec![],
                    )
                    .await
                    .unwrap(),
                    "gateway" => {
                        cfg.base_url.clear();
                        Client::new(
                            &Context::background(),
                            cfg,
                            env(&[]),
                            vec![options::with_gateway(srv.uri())],
                        )
                        .await
                        .unwrap()
                    }
                    "vertex" => Client::new(
                        &Context::background(),
                        cfg,
                        env(&[("GOOGLE_GENAI_USE_VERTEXAI", "1")]),
                        vec![options::with_token_source(fixed_token_source("test-token"))],
                    )
                    .await
                    .unwrap(),
                    _ => unreachable!(),
                };
                assert_eq!(
                    client.api_surface,
                    match surface {
                        "direct" => API_SURFACE_GEMINI_API,
                        "gateway" => API_SURFACE_GATEWAY,
                        "vertex" => API_SURFACE_VERTEX_AI,
                        _ => unreachable!(),
                    }
                );
                let request_tools = if *want_custom {
                    vec![Tool {
                        name: "read_file".to_owned(),
                        description: "Read a local file".to_owned(),
                        parameters: json!({"type": "object"}),
                        ..Default::default()
                    }]
                } else {
                    vec![]
                };
                drain(
                    client
                        .create_chat_completion_stream(
                            &Context::background(),
                            &[user_msg("Summarize https://docs.docker.com/")],
                            &request_tools,
                        )
                        .await
                        .unwrap(),
                )
                .await;

                let reqs = requests(&srv).await;
                assert_eq!(reqs.len(), 1, "{surface}/{name}");
                let body = body_of(&reqs[0]);
                let types: Vec<&str> = body["tools"]
                    .as_array()
                    .map(|tools| {
                        tools
                            .iter()
                            .filter_map(|t| t.get("type").and_then(Value::as_str))
                            .collect()
                    })
                    .unwrap_or_default();
                assert_eq!(
                    types.contains(&"url_context"),
                    *want_url,
                    "{surface}/{name}"
                );
                assert_eq!(
                    types.contains(&"google_search"),
                    *want_search,
                    "{surface}/{name}"
                );
                assert_eq!(
                    types.contains(&"function"),
                    *want_custom,
                    "{surface}/{name}"
                );
                assert!(
                    body["generation_config"]
                        .get("stream_function_call_arguments")
                        .is_none(),
                    "{surface}/{name}"
                );
            }
        }
    }

    /// Go `TestAudioInlineDataWire`: inline audio documents ride the input
    /// content as `{"type": "audio", "mime_type", "data"}` base64 parts.
    #[tokio::test]
    async fn audio_inline_data_wire() {
        for mime in [
            "audio/wav",
            "audio/mpeg",
            "audio/ogg",
            "audio/pcm; rate=24000",
        ] {
            let srv = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(sse(&text_response_events("hi")))
                .mount(&srv)
                .await;
            let mut cfg = ModelConfig::new("google", "gemini-audio-test");
            cfg.base_url = srv.uri();
            cfg.capabilities = Some(CapabilitiesConfig {
                audio: true,
                ..Default::default()
            });
            let client = Client::new(
                &Context::background(),
                cfg,
                env(&[("GOOGLE_API_KEY", "test")]),
                vec![],
            )
            .await
            .unwrap();

            let data = [0u8, 1, 255, 254];
            let doc = Document {
                name: "audio".to_owned(),
                mime_type: mime.to_owned(),
                size: 0,
                source: DocumentSource {
                    inline_data: data.to_vec(),
                    ..Default::default()
                },
            };
            let messages = vec![Message {
                role: MessageRole::User,
                multi_content: vec![
                    MessagePart {
                        kind: Some(MessagePartType::Text),
                        text: "before".to_owned(),
                        image_url: None,
                        file: None,
                        document: None,
                    },
                    MessagePart {
                        kind: Some(MessagePartType::Document),
                        text: String::new(),
                        image_url: None,
                        file: None,
                        document: Some(doc.clone()),
                    },
                    MessagePart {
                        kind: Some(MessagePartType::Text),
                        text: "audio note".to_owned(),
                        image_url: None,
                        file: None,
                        document: None,
                    },
                    MessagePart {
                        kind: Some(MessagePartType::Document),
                        text: String::new(),
                        image_url: None,
                        file: None,
                        document: Some(doc),
                    },
                ],
                ..Default::default()
            }];
            drain(
                client
                    .create_chat_completion_stream(&Context::background(), &messages, &[])
                    .await
                    .unwrap(),
            )
            .await;

            let reqs = requests(&srv).await;
            assert_eq!(reqs.len(), 1, "{mime}");
            let body = body_of(&reqs[0]);
            let input = body["input"].as_array().expect("input array");
            assert_eq!(input.len(), 1, "{mime}");
            let want = json!([
                {"type": "text", "text": "before"},
                {"type": "audio", "mime_type": mime, "data": b64(&data)},
                {"type": "text", "text": "audio note"},
                {"type": "audio", "mime_type": mime, "data": b64(&data)},
            ]);
            assert!(json_eq(&want, &input[0]["content"]), "{mime}");
        }
    }
}
