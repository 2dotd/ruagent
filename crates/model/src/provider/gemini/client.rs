//! Port of `pkg/model/provider/gemini/client.go`: client construction
//! (surface detection, credentials, middleware chain) and chat-request
//! assembly. Stream dispatch and the provider trait impls land with the
//! next slice.
//!
//! Deviations from Go:
//! - The genai SDK client (`clientFn`) is replaced by `platform::httpclient`;
//!   the gateway backend (`base.NewGatewayClient`) is a typed
//!   not-supported-yet error at construction, mirroring the anthropic/openai
//!   ports (Go's `gateway_sse_keepalive_test.go` has no Rust counterpart).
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

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::chat::Message;
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};
use serde_json::Value;

use crate::config::{environment, ModelConfig};
use crate::httpclient::{HttpClient, HttpError, HttpResult, Middleware, Next};
use crate::provider::catalog;
use crate::provider::contracts::Config;
use crate::provider::options::{self, Opt, TokenSource};

use super::diagnostics::{new_request_shape, API_SURFACE_GEMINI_API, API_SURFACE_VERTEX_AI};
use super::request::{build_chat_request, ChatRequest};
use super::thinking::WarnFlags;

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
    /// Direct-path API key (`x-goog-api-key`); empty on Vertex.
    pub(crate) api_key: String,
    /// Vertex project/location (empty on the Developer API).
    pub(crate) project: String,
    pub(crate) location: String,
    /// Vertex bearer source; resolved per request by the outermost
    /// middleware (Go `bearerTokenTransport`).
    pub(crate) token_source: Option<TokenSource>,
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
    async fn handle(
        &self,
        ctx: &Context,
        mut req: reqwest::Request,
        next: Next<'_>,
    ) -> HttpResult {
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
    cfg.provider_opts
        .get(name)
        .is_some_and(|v| !v.is_null())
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
        if !global.gateway().is_empty() {
            // Go `base.NewGatewayClient`; tracked in docs/port/model.md.
            return Err(Error::Provider(
                "models gateway is not supported yet for Gemini clients".into(),
            ));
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
            let has_custom_base = !cfg.base_url.is_empty();
            if location.is_empty() && api_key.is_empty() && !has_custom_base {
                // No location, no API key, no custom base URL → global.
                location = "global".to_owned();
            }
            if !config_sufficient && !has_custom_base {
                return Err(Error::Provider(
                    "project/location or API key must be set when using Vertex AI backend"
                        .into(),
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
        let base_url = if !cfg.base_url.is_empty() {
            cfg.base_url.trim_end_matches('/').to_owned()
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
            project,
            location,
            token_source: if vertex { token_source } else { None },
            warn: WarnFlags::default(),
        })
    }

    /// Go `(c *Client).CreateChatCompletionStream`'s request assembly: the
    /// empty-messages guard, the wire body, and the request-shape
    /// diagnostics. HTTP dispatch lands with the stream slice.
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::environment::MapEnvProvider;
    use crate::config::ModelConfigExt;
    use crate::provider::options;
    use ruagent_core::Context;
    use serde_json::json;

    fn env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
        Arc::new(MapEnvProvider::new(pairs.iter().copied()))
    }

    fn token_source(token: &'static str) -> TokenSource {
        Arc::new(move |_ctx: &Context| {
            Box::pin(async move { Ok::<_, String>(token.to_owned()) })
        })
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

    // Go `TestNewClient_TokenKey`. The Go success rows stream a request and
    // assert the wire `X-Goog-Api-Key` header; the Rust port asserts the
    // resolved key at construction (the wire rows ride the slice-b e2e).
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
                want_err: Some(
                    "GOOGLE_API_KEY or GEMINI_API_KEY environment variable is required",
                ),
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
            let client = Client::new(
                &Context::background(),
                mc(row.token_key, vec![]),
                env(&row.env),
                vec![],
            )
            .await;
            match (&row.want_key, &row.want_err) {
                (Some(want), None) => {
                    let client = client.unwrap_or_else(|e| panic!("{}: {e}", row.name));
                    assert_eq!(client.api_key, *want, "{}", row.name);
                }
                (None, Some(want)) => {
                    let err = client.unwrap_err();
                    assert_eq!(
                        err.to_string(),
                        format!("provider: {want}"),
                        "{}",
                        row.name
                    );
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
            err.to_string().contains("requires an explicit token source"),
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
            err.to_string().contains("requires an explicit token source"),
            "{err}"
        );
        assert!(!err.to_string().contains("credentials.json"), "{err}");
    }
}
