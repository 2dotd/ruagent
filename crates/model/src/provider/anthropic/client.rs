//! Port of `anthropic/client.go` and `beta_client.go`: construction (auth,
//! validation) and request building for the standard and Beta Messages API.

use std::any::Any;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::chat::{Message, MessageRole};
use ruagent_core::provider::{MessageStream, ModelId, Provider};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};
use serde_json::{json, Map, Value};

use super::adapter::StreamAdapter;
use super::attribution::{ServedHandle, ServedStream};
use super::compaction::BETA_NATIVE_COMPACTION;
use super::conversation_updates::{
    apply_conversation_updates, cache_preserving_updates_enabled, validate_cache_preserving_updates,
};
use super::convert::{
    convert_tools, error_tool_result_ids, extract_system_blocks, without_deferral,
};
use super::fallbacks::{
    fallback_targets, parse_fallbacks, replayed_fallback_targets, validate_fallback_host,
    without_rejected_sampling, BETA_SERVER_SIDE_FALLBACK,
};
use super::federation::RequestOption;
use super::thinking::{
    apply_speed, fast_mode_enabled, rejects_sampling, set_output_config, validate_speed,
    validate_thinking_options, BETA_INTERLEAVED_THINKING,
};
use super::workload_auth::{FederationAuth, TokenCache};
use super::wrap::{is_context_length_error, wrap_anthropic_error, ApiError};
use super::PROVIDER_STATE_NAME;
use crate::config::{environment, ModelConfig, TaskBudget};
use crate::httpclient::{HttpClient, HttpError, HttpResult, Middleware, Next, RetryPolicy};
use crate::modelinfo;
use crate::provider::contracts::{Config, ModelProvider, RebuildProviderFn};
use crate::provider::modelsgateway;
use crate::provider::oaistream;
use crate::provider::options::{self, ModelOptions, Opt};
use crate::provider::providerutil;

pub const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
pub const ANTHROPIC_VERSION: &str = "2023-06-01";
/// Go default when `max_tokens` is unset: safe for every Anthropic model.
pub const DEFAULT_MAX_TOKENS: i64 = 8192;

pub const BETA_FINE_GRAINED_TOOL_STREAMING: &str = "fine-grained-tool-streaming-2025-05-14";
pub const BETA_STRUCTURED_OUTPUTS: &str = "structured-outputs-2025-11-13";
pub const BETA_TASK_BUDGETS: &str = "task-budgets-2026-03-13";
pub const BETA_CACHE_DIAGNOSIS: &str = "cache-diagnosis-2026-04-07";

/// Go `anthropic.Client`.
pub struct Client {
    pub(crate) cfg: Config,
    http: HttpClient,
    api_key: String,
    /// Request endpoint root; `cfg.base_url` keeps Go's `BaseURL` (possibly empty).
    endpoint: String,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("anthropic::Client")
            .field("model", &self.cfg.model_config.model)
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

/// Go `option.WithAuthToken` in the gateway branch: the Docker gateway's
/// bearer rides alongside `x-api-key`.
struct GatewayBearer(String);

#[async_trait]
impl Middleware for GatewayBearer {
    async fn handle(&self, ctx: &Context, mut req: reqwest::Request, next: Next<'_>) -> HttpResult {
        let value = format!("Bearer {}", self.0)
            .parse()
            .map_err(|e: http::header::InvalidHeaderValue| HttpError::Other(e.to_string()))?;
        req.headers_mut().insert(http::header::AUTHORIZATION, value);
        next.run(ctx, req).await
    }
}

/// A built Messages API request.
#[derive(Debug, Clone)]
pub struct BuiltRequest {
    pub body: Map<String, Value>,
    pub betas: Vec<String>,
    pub beta: bool,
    pub max_tokens: i64,
    /// Go `requestContext`: the conversation update this turn recorded.
    pub request_context: Option<Value>,
}

/// Go `clampMaxTokens`: cap to the remaining window minus 1024 tokens, at least 1.
pub fn clamp_max_tokens(limit: i64, used: i64, configured: i64) -> i64 {
    let remaining = (limit - used - 1024).max(1);
    configured.min(remaining)
}

fn cache_diagnostics_enabled(c: &ModelConfig) -> bool {
    providerutil::get_provider_opt_bool(&c.provider_opts, "cache_diagnostics").unwrap_or(false)
}

/// Go `configureCacheDiagnostics`: points at the last Anthropic reply.
fn configure_cache_diagnostics(
    body: &mut Map<String, Value>,
    betas: &mut Vec<String>,
    messages: &[Message],
) {
    betas.push(BETA_CACHE_DIAGNOSIS.into());
    let previous = messages
        .iter()
        .rev()
        .filter(|m| m.role == MessageRole::Assistant)
        .filter_map(|m| m.provider_state.as_ref())
        .find(|s| s.provider == PROVIDER_STATE_NAME && !s.message_id.is_empty())
        .map_or(Value::Null, |s| json!(s.message_id));
    body.insert(
        "diagnostics".into(),
        json!({"previous_message_id": previous}),
    );
}

impl Client {
    /// Go `NewClient`.
    pub async fn new(
        _ctx: &Context,
        cfg: ModelConfig,
        env: Arc<dyn environment::Provider>,
        opts: Vec<Opt>,
    ) -> Result<Self> {
        if cfg.provider != "anthropic" {
            tracing::error!(actual_type = %cfg.provider, "Anthropic client creation failed: model type must be 'anthropic'");
            return Err(Error::Provider("model type must be 'anthropic'".into()));
        }
        let global = options::apply(&opts);
        let cfg = without_rejected_sampling(cfg, global.auxiliary_no_thinking());
        validate_thinking_options(&cfg)?;
        validate_cache_preserving_updates(&cfg)?;
        validate_speed(&cfg)?;
        validate_fallback_host(&cfg, global.gateway())?;

        if !global.gateway().is_empty() {
            if cfg.auth.is_some() {
                return Err(Error::Provider(
                    "anthropic: auth and Docker AI Gateway are mutually exclusive".into(),
                ));
            }
            // Go anthropic/client.go gateway branch: `base.NewGatewayClient`
            // per SDK call; the Rust http client is built once here and the
            // gateway layer refreshes auth per request.
            let gateway = global.gateway();
            modelsgateway::gateway::verify_docker_gateway_auth(Some(&env), gateway).await?;
            let conn = modelsgateway::gateway::new_gateway_client(
                Some(env.clone()),
                gateway,
                "https://api.anthropic.com/",
                "/",
                &cfg,
                Some(&global),
                vec![],
            )
            .await?;
            let mut http = conn.http_client;
            // Go `option.WithAuthToken`: the gateway bearer rides alongside
            // `x-api-key`.
            if !conn.auth_token.is_empty() {
                http = http.with_middleware(Arc::new(GatewayBearer(conn.auth_token.clone())));
            }
            tracing::debug!(model = %cfg.model, "Anthropic client created successfully");
            return Ok(Self {
                cfg: Config::new(cfg, global, env, conn.base_url.clone()),
                http,
                api_key: conn.auth_token,
                endpoint: conn.base_url,
            });
        }
        let mut federation = None;
        if let Some(auth) = &cfg.auth {
            if auth.r#type != "workload_identity_federation" {
                return Err(Error::Provider(format!(
                    "anthropic: unsupported auth.type {:?}",
                    auth.r#type
                )));
            }
            if auth.federation.is_none() {
                return Err(Error::Provider("anthropic: workload_identity_federation block is required when auth.type is workload_identity_federation".into()));
            }
            tracing::debug!(
                federation_rule_id = %auth.federation.as_ref().map(|f| f.federation_rule_id.as_str()).unwrap_or_default(),
                "Anthropic client using workload identity federation"
            );
            let opts = super::federation::request_options(auth.federation.as_ref(), env.clone())
                .map_err(|e| {
                    Error::Provider(format!("anthropic workload identity federation: {e}"))
                })?;
            federation = opts.into_iter().next();
        }
        let mut api_key = String::new();
        if federation.is_none() {
            let token_key = if cfg.token_key.is_empty() {
                "ANTHROPIC_API_KEY".to_owned()
            } else {
                cfg.token_key.clone()
            };
            api_key = env.get(&token_key).await.unwrap_or_default();
            if api_key.is_empty() {
                return Err(Error::Provider(format!(
                    "{token_key} environment variable is required"
                )));
            }
            tracing::debug!(token_key = %token_key, "Anthropic API key found");
        }

        // The SDK honours ANTHROPIC_BASE_URL; recording it lets endpoint checks see it.
        let base_url = if cfg.base_url.is_empty() {
            std::env::var("ANTHROPIC_BASE_URL").unwrap_or_default()
        } else {
            cfg.base_url.clone()
        };
        let endpoint = if base_url.is_empty() {
            DEFAULT_BASE_URL.to_owned()
        } else {
            base_url.clone()
        };
        let mut http = global.wrap_transport(HttpClient::new());
        // Go `option.WithFederationTokenProvider`: bearer tokens from the
        // OAuth exchange replace the API key.
        if let Some(RequestOption::FederationTokenProvider { provider, options }) = federation {
            let cache = Arc::new(TokenCache::new(provider, options));
            let auth = FederationAuth::new(cache, &endpoint).map_err(Error::Provider)?;
            http = http.with_middleware(Arc::new(auth));
        }
        // Go anthropic/client.go:95-99 — direct path only (the gateway is
        // rejected above), opencode wrapped after the transport wrapper,
        // same ordering as openai's client.go:159.
        let http = crate::provider::base::wrap_opencode_session(&cfg, http);
        tracing::debug!(model = %cfg.model, "Anthropic client created successfully");
        Ok(Self {
            cfg: Config::new(cfg, global, env, base_url),
            http,
            api_key,
            endpoint,
        })
    }

    /// A client without credentials, like Go's `&Client{Config: …}` in tests
    /// and `sentRequestShape`.
    pub(crate) fn bare(cfg: ModelConfig, opts: ModelOptions) -> Self {
        let env: Arc<dyn environment::Provider> = Arc::new(environment::MapEnvProvider::new(
            std::iter::empty::<(&str, &str)>(),
        ));
        Self {
            cfg: Config::new(cfg, opts, env, ""),
            http: HttpClient::new(),
            api_key: String::new(),
            endpoint: DEFAULT_BASE_URL.to_owned(),
        }
    }

    /// Go `newScriptedClient`: a client aimed at a test server that skips
    /// construction-time validation (e.g. the Claude-API-only fallback host).
    #[cfg(test)]
    pub(crate) fn scripted(cfg: ModelConfig, opts: Vec<Opt>, url: &str) -> Self {
        let mut c = Self::bare(cfg, options::apply(&opts));
        c.api_key = "test-key".into();
        c.endpoint = url.to_owned();
        c
    }

    /// Go `NewClientFromFactoryWithOptions` validation slice: the checks that
    /// run before a factory builds the underlying client, so configuration
    /// errors surface without requiring provider credentials.
    pub(crate) fn validate_for_factory(cfg: &ModelConfig) -> Result<()> {
        validate_thinking_options(cfg)?;
        validate_cache_preserving_updates(cfg)?;
        validate_speed(cfg)?;
        Ok(())
    }

    /// Go `NewClientFromFactoryWithOptions` assembly seam: options are already
    /// applied and the caller built the HTTP stack (e.g. the Vertex endpoint
    /// and its bearer middleware); the direct-API auth checks do not run.
    pub(crate) fn from_factory(
        cfg: ModelConfig,
        env: Arc<dyn environment::Provider>,
        global: ModelOptions,
        http: HttpClient,
        endpoint: String,
    ) -> Self {
        Self {
            cfg: Config::new(cfg, global, env, ""),
            http,
            api_key: String::new(),
            endpoint,
        }
    }

    pub fn model_config(&self) -> &ModelConfig {
        &self.cfg.model_config
    }

    /// Go `contextLimit`: declared window, catalogue, then the 200k Claude floor.
    pub(crate) fn context_limit(&self) -> i64 {
        let n = self.cfg.model_config.declared_context_window();
        if n > 0 {
            return n;
        }
        modelinfo::context_limit(
            self.cfg.model_options.models_dev_store(),
            &self.cfg.id(),
            modelinfo::DEFAULT_ANTHROPIC_CONTEXT_LIMIT,
        )
    }

    /// Go `supportsDeferredTools`.
    pub(crate) fn supports_deferred_tools(&self) -> bool {
        let c = &self.cfg.model_config;
        providerutil::get_provider_opt_bool(&c.provider_opts, "supports_deferred_tools")
            .unwrap_or_else(|| modelinfo::supports_deferred_tools(&c.provider, &c.model))
    }

    /// Go `toolsWithSupportedDeferral`: deferred tools load upfront when the
    /// model lacks tool search or the load point is an error result (where
    /// Anthropic rejects `tool_reference` content).
    pub(crate) fn tools_with_supported_deferral(
        &self,
        tools: &[Tool],
        messages: &[Message],
    ) -> Vec<Tool> {
        if !self.supports_deferred_tools() {
            return without_deferral(tools, |_| true);
        }
        let errors = error_tool_result_ids(messages);
        let at_error =
            |t: &Tool| t.deferred && errors.contains(&t.deferred_at_tool_call_id.as_str());
        if !tools.iter().any(at_error) {
            return tools.to_vec();
        }
        tracing::warn!(
            "Anthropic: deferred tools are anchored at an error tool result, loading them upfront"
        );
        without_deferral(tools, at_error)
    }

    /// The Beta Messages API carries interleaved thinking, structured output,
    /// task budgets, thinking binding, progress updates, cache diagnosis,
    /// server-side fallbacks and fast mode.
    pub fn uses_beta(&self) -> bool {
        let c = &self.cfg.model_config;
        self.interleaved_thinking_enabled()
            || self.cfg.model_options.structured_output().is_some()
            || !TaskBudget::is_zero(c.task_budget.as_ref())
            || self.thinking_binding_behavior().is_some()
            || self.progress_updates_enabled()
            || cache_diagnostics_enabled(c)
            || cache_preserving_updates_enabled(&c.provider_opts)
            || self.server_side_fallbacks_enabled()
            || fast_mode_enabled(&c.provider_opts)
    }

    fn apply_sampling(&self, body: &mut Map<String, Value>, thinking: bool) {
        let c = &self.cfg.model_config;
        if !thinking && !rejects_sampling(&c.model) {
            if let Some(t) = c.temperature {
                body.insert("temperature".into(), json!(t));
            }
            if let Some(p) = c.top_p {
                body.insert("top_p".into(), json!(p));
            }
            if let Some(k) = providerutil::get_provider_opt_int64(&c.provider_opts, "top_k") {
                body.insert("top_k".into(), json!(k));
                tracing::debug!(value = k, "Anthropic provider_opts: set top_k");
            }
        } else if c.temperature.is_some() || c.top_p.is_some() {
            tracing::debug!(
                "Anthropic extended thinking enabled, ignoring temperature/top_p settings"
            );
        }
    }

    /// Go `CreateChatCompletionStream` / `createBetaStream` request body.
    pub fn build_request(&self, messages: &[Message], tools: &[Tool]) -> Result<BuiltRequest> {
        let c = &self.cfg.model_config;
        if modelinfo::lookup_claude5(&c.model).is_some()
            && providerutil::final_assistant_prefill(messages)
        {
            return Err(Error::Provider(format!(
                "{} does not accept a final assistant message (prefill)",
                c.model
            )));
        }
        let mut max_tokens = match self.cfg.model_options.max_tokens() {
            0 => DEFAULT_MAX_TOKENS,
            n => n,
        };
        max_tokens = self.adjust_max_tokens_for_thinking(max_tokens)?;
        max_tokens = self.floor_max_tokens_for_no_thinking(max_tokens);
        let beta = self.uses_beta() || self.has_native_compaction(messages);
        if beta {
            max_tokens = self.adjust_max_tokens_for_thinking(max_tokens)?;
        }

        let tools = self.tools_with_supported_deferral(tools, messages);
        let mut all_tools = convert_tools(&tools)?;
        if let Some(sel) = super::strict_tools::strict_tools_opt(&c.provider_opts) {
            // The Beta path also charges the output schema against the budget.
            let output = beta
                .then(|| self.cfg.model_options.structured_output())
                .flatten()
                .map(|so| serde_json::to_value(&so.schema))
                .transpose()?;
            sel.apply(&mut all_tools, output.as_ref())
                .map_err(Error::Provider)?;
        }
        let converted = self.convert_messages(messages, &tools, beta)?;
        if converted.is_empty() {
            return Err(Error::Provider(
                "no messages to send after conversion: all messages were filtered out".into(),
            ));
        }
        let (system, transient) = if beta {
            self.beta_system_context(messages)
        } else {
            (extract_system_blocks(messages), Vec::new())
        };

        let mut body = Map::new();
        body.insert("model".into(), json!(c.model));
        body.insert("max_tokens".into(), json!(max_tokens));
        if !system.is_empty() {
            body.insert("system".into(), Value::Array(system));
        }
        body.insert("messages".into(), Value::Array(converted));
        // Go always sets params.Tools (the SDK marshals the empty slice as
        // `[]`), so the wire body carries `"tools":[]` even with no tools;
        // cassettes recorded from Go depend on that shape.
        if !all_tools.is_empty() {
            tracing::debug!(
                tool_count = tools.len(),
                "Adding tools to Anthropic request"
            );
        }
        body.insert("tools".into(), Value::Array(all_tools));
        body.insert("stream".into(), json!(true));

        let mut betas = vec![BETA_FINE_GRAINED_TOOL_STREAMING.to_owned()];
        if !beta {
            let thinking = self.apply_thinking_config(&mut body, &mut betas, max_tokens, false);
            self.apply_sampling(&mut body, thinking);
            return Ok(BuiltRequest {
                body,
                betas,
                beta,
                max_tokens,
                request_context: None,
            });
        }

        // An explicit interleaved_thinking: false still holds on this path.
        if !c.provider_opts.contains_key("interleaved_thinking")
            || self.interleaved_thinking_enabled()
        {
            betas.insert(0, BETA_INTERLEAVED_THINKING.into());
        }
        if let Some(so) = self.cfg.model_options.structured_output() {
            tracing::debug!(name = %so.name, "Anthropic Beta API using structured output");
            betas.push(BETA_STRUCTURED_OUTPUTS.into());
            set_output_config(
                &mut body,
                "format",
                json!({"type": "json_schema", "schema": serde_json::to_value(&so.schema)?}),
            );
        }
        self.apply_thinking_config(&mut body, &mut betas, max_tokens, true);
        self.apply_thinking_binding(&mut body, &mut betas);
        let thinking = matches!(
            body.get("thinking")
                .and_then(|t| t.get("type"))
                .and_then(Value::as_str),
            Some("enabled" | "adaptive")
        );
        self.apply_sampling(&mut body, thinking);
        // Go `configureTaskBudget`: older models reject it; not gated by model.
        if let Some(tb) = c.task_budget.as_ref().and_then(TaskBudget::as_map) {
            betas.push(BETA_TASK_BUDGETS.into());
            set_output_config(&mut body, "task_budget", Value::Object(tb));
        }
        apply_speed(&mut body, &mut betas, &c.provider_opts);
        if self.server_side_fallbacks_enabled() {
            if let Ok(spec) = parse_fallbacks(&c.provider_opts) {
                if spec.enabled() {
                    betas.push(BETA_SERVER_SIDE_FALLBACK.into());
                    body.insert("fallbacks".into(), spec.param());
                }
            }
        }
        if cache_diagnostics_enabled(c) {
            configure_cache_diagnostics(&mut body, &mut betas, messages);
        }
        if self.has_native_compaction(messages) {
            betas.push(BETA_NATIVE_COMPACTION.into());
        }
        let mut request_context = None;
        if self.records_conversation_updates(messages) {
            request_context =
                apply_conversation_updates(&c.model, &mut body, &mut betas, messages, transient)?
                    .request_context;
        }
        Ok(BuiltRequest {
            body,
            betas,
            beta,
            max_tokens,
            request_context,
        })
    }

    fn url(&self, path: &str, beta: bool) -> String {
        let mut u = format!("{}/{path}", self.endpoint.trim_end_matches('/'));
        if beta {
            u.push_str("?beta=true");
        }
        u
    }

    pub(crate) fn post(
        &self,
        path: &str,
        body: &Value,
        betas: &[String],
        beta: bool,
    ) -> Result<reqwest::Request> {
        let mut rb = self
            .http
            .inner()
            .post(self.url(path, beta))
            .header(http::header::CONTENT_TYPE, "application/json")
            .header(http::header::ACCEPT, "application/json")
            .header("anthropic-version", ANTHROPIC_VERSION)
            .body(serde_json::to_vec(body)?);
        // The SDK sends no x-api-key without one; federation auth keys off that.
        if !self.api_key.is_empty() {
            rb = rb.header("x-api-key", &self.api_key);
        }
        if !betas.is_empty() {
            rb = rb.header("anthropic-beta", betas.join(","));
        }
        rb.build().map_err(|e| Error::Provider(e.to_string()))
    }

    fn retry_policy(&self) -> RetryPolicy {
        if self.cfg.model_options.generating_title() {
            RetryPolicy::none()
        } else {
            RetryPolicy::default()
        }
    }

    /// Sends a request; a non-2xx reply becomes `(ApiError, Retry-After)`.
    pub(crate) async fn send(
        &self,
        ctx: &Context,
        req: reqwest::Request,
    ) -> Result<std::result::Result<reqwest::Response, (ApiError, Option<String>)>> {
        let method = req.method().to_string();
        let url = req.url().to_string();
        let resp = self.http.send(ctx, req, self.retry_policy()).await?;
        let status = resp.status().as_u16();
        if status < 400 {
            return Ok(Ok(resp));
        }
        let header = |k: &str| {
            resp.headers()
                .get(k)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let request_id = header("request-id").unwrap_or_default();
        let retry_after = header("retry-after");
        let body = resp.text().await.unwrap_or_default();
        Ok(Err((
            ApiError::new(&method, &url, status, &request_id, &body),
            retry_after,
        )))
    }

    /// Go `countAnthropicTokens` / `countAnthropicTokensBeta`.
    pub(crate) async fn count_tokens(&self, ctx: &Context, req: &BuiltRequest) -> Result<i64> {
        let mut body = Map::new();
        for key in ["model", "messages", "system", "tools"] {
            if let Some(v) = req.body.get(key) {
                body.insert(key.into(), v.clone());
            }
        }
        let betas = if req.beta { req.betas.clone() } else { vec![] };
        let http_req = self.post(
            "v1/messages/count_tokens",
            &Value::Object(body),
            &betas,
            req.beta,
        )?;
        match self.send(ctx, http_req).await? {
            Ok(resp) => {
                let v: Value = resp
                    .json()
                    .await
                    .map_err(|e| Error::Provider(e.to_string()))?;
                Ok(v.get("input_tokens").and_then(Value::as_i64).unwrap_or(0))
            }
            Err((e, ra)) => Err(wrap_anthropic_error(e, ra.as_deref())),
        }
    }

    async fn stream_request(&self, ctx: &Context, req: &BuiltRequest) -> Result<ServedStream> {
        let body = Value::Object(req.body.clone());
        let http_req = self.post("v1/messages", &body, &req.betas, req.beta)?;
        let url = http_req.url().to_string();
        let resp = match self.send(ctx, http_req).await? {
            Ok(resp) => resp,
            Err((err, retry_after)) => {
                if self.cfg.model_options.generating_title() || !is_context_length_error(&err) {
                    return Err(wrap_anthropic_error(err, retry_after.as_deref()));
                }
                // Single retry with max_tokens clamped to what the prompt leaves.
                let used = match self.count_tokens(ctx, req).await {
                    Ok(n) => n,
                    Err(e) => {
                        tracing::warn!(error = %e, "Failed to count tokens for retry, skipping");
                        return Err(wrap_anthropic_error(err, retry_after.as_deref()));
                    }
                };
                let clamped = clamp_max_tokens(self.context_limit(), used, req.max_tokens);
                if clamped >= req.max_tokens {
                    tracing::warn!("Token count does not require clamping, not retrying");
                    return Err(wrap_anthropic_error(err, retry_after.as_deref()));
                }
                tracing::warn!(
                    original = req.max_tokens,
                    clamped,
                    used,
                    "Retrying with clamped max_tokens after context length error"
                );
                let mut retry = body.clone();
                retry["max_tokens"] = json!(clamped);
                let http_req = self.post("v1/messages", &retry, &req.betas, req.beta)?;
                match self.send(ctx, http_req).await? {
                    Ok(resp) => resp,
                    Err((e, ra)) => return Err(wrap_anthropic_error(e, ra.as_deref())),
                }
            }
        };
        let events = oaistream::events_from_response(resp);
        let served = ServedHandle::new(self.cfg.clone());
        let mut adapter = StreamAdapter::new(events, self.cfg.track_usage_enabled(), "POST", &url)
            .with_request_context(req.request_context.clone());
        // Go: only the Beta adapter is a `ServedStream`.
        if req.beta {
            adapter = adapter.with_attribution(
                served.slot(),
                &self.cfg.model_config.model,
                self.fallback_models(req),
            );
        }
        Ok(ServedStream::new(adapter.into_stream(), served))
    }

    /// Go `ad.fallbackModels`: configured targets plus the models replayed
    /// fallback markers handed the conversation to.
    fn fallback_models(&self, req: &BuiltRequest) -> Vec<String> {
        let mut models = if self.server_side_fallbacks_enabled() {
            fallback_targets(&self.cfg.model_config.provider_opts)
        } else {
            Vec::new()
        };
        if let Some(Value::Array(messages)) = req.body.get("messages") {
            models.extend(replayed_fallback_targets(messages));
        }
        models
    }

    /// Go `CreateChatCompletionStream` with the `ServedStream` seam: the
    /// stream also reports the model a server fallback handed the turn to.
    pub async fn create_served_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<ServedStream> {
        tracing::debug!(model = %self.cfg.model_config.model, message_count = messages.len(), tool_count = tools.len(), "Creating Anthropic chat completion stream");
        let req = self.build_request(messages, tools)?;
        tracing::debug!(model = %self.cfg.model_config.model, max_tokens = req.max_tokens, beta = req.beta, "Anthropic chat completion stream request");
        // Go logs the standard-path request; attachment payloads never reach the log.
        if !req.beta && tracing::enabled!(tracing::Level::DEBUG) {
            let request = request_log(ctx, &req, messages);
            tracing::debug!(request = %request, "Request");
        }
        self.stream_request(ctx, &req).await
    }
}

/// Go's `Request` debug log body: the wire request with attachment
/// payloads redacted (`attachment.RedactRequest`).
pub(crate) fn request_log(ctx: &Context, req: &BuiltRequest, messages: &[Message]) -> String {
    match serde_json::to_vec(&req.body) {
        Ok(json) => String::from_utf8_lossy(&ruagent_platform::attachment::redact_request(
            ctx, &json, messages,
        ))
        .into_owned(),
        Err(error) => {
            tracing::error!(%error, "Failed to marshal Anthropic request");
            String::new()
        }
    }
}

#[async_trait]
impl Provider for Client {
    fn base_config_any(&self) -> Option<&dyn std::any::Any> {
        Some(ModelProvider::base_config(self))
    }
    fn id(&self) -> ModelId {
        self.cfg.id()
    }

    fn as_reranking(&self) -> Option<&dyn ruagent_core::provider::RerankingProvider> {
        Some(self)
    }

    async fn create_chat_completion_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream> {
        Ok(Box::pin(
            self.create_served_stream(ctx, messages, tools).await?,
        ))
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

#[cfg(test)]
pub(crate) mod tests;
