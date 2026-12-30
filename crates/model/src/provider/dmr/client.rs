//! Port of `provider/dmr/client.go`: client construction (endpoint discovery,
//! availability verification, engine configuration), Chat Completions request
//! shaping and the streaming path, plus the provider/embedding trait impls
//! (Go `embed.go` methods). See docs/port/model.md.

use std::any::Any;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::chat::Message;
use ruagent_core::provider::{
    BatchEmbeddingProvider, BatchEmbeddingResult, Document, EmbeddingProvider, EmbeddingResult,
    MessageStream, ModelId, Provider, RerankingProvider,
};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};
use serde_json::{json, Map, Value};

use super::available::check_model_available;
use super::configure::{
    build_configure_backend_config, build_vllm_request_fields, configure_model,
    parse_dmr_provider_opts, ENGINE_VLLM, NO_THINKING_MIN_OUTPUT_TOKENS,
};
use super::pull::pull_docker_model_if_needed;
use super::schema::convert_parameters_to_schema;
use crate::config::{environment, ModelConfig};
use crate::httpclient::{HttpClient, RetryPolicy};
use crate::modelinfo;
use crate::provider::catalog;
use crate::provider::contracts::{Config, ModelProvider};
use crate::provider::dmr::dmrmodels::{
    docker_model_endpoint_and_engine, err_not_installed, has_docker_connection,
    is_not_installed_error, resolve_base_url,
};
use crate::provider::oaistream;
use crate::provider::options::{self, Opt};
use crate::provider::providerutil;

/// Go `dmr.Client`. The construction-time state mirrors Go's embedded
/// `base.Config` plus the SDK-free HTTP client, engine and attachment caps.
pub struct Client {
    pub(crate) cfg: Config,
    pub(crate) http: HttpClient,
    /// Empty in gateway mode: engine-gated request shaping stays on defaults.
    pub(crate) engine: String,
    /// Records the document MIME types this DMR-hosted model is declared to
    /// accept natively, parsed from provider_opts.supports_images /
    /// supports_pdf. models.dev has no "dmr" provider, so capabilities cannot
    /// be detected there and must be declared explicitly; the zero value is
    /// text-only, matching the previous conservative behavior.
    pub(crate) attachment_caps: modelinfo::ModelCapabilities,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("dmr::Client")
            .field("model", &self.cfg.model_config.model)
            .field("base_url", &self.cfg.base_url)
            .field("engine", &self.engine)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Go `NewClient`. Go's `cfg == nil` guard is guaranteed by the type
    /// system and is not applicable here.
    pub async fn new(
        ctx: &Context,
        cfg: ModelConfig,
        env: Arc<dyn environment::Provider>,
        opts: Vec<Opt>,
    ) -> Result<Self> {
        if cfg.provider != "dmr" {
            tracing::error!(actual_type = %cfg.provider, "DMR client creation failed");
            return Err(Error::Provider("model type must be 'dmr'".into()));
        }

        let global = options::apply(&opts);
        if !global.gateway().is_empty() {
            // Go builds a gateway-scoped base URL and HTTP client here
            // (`base.NewGatewayClient`); the RU port rejects gateway mode
            // like the openai/anthropic clients.
            return Err(Error::Provider(
                "models gateway is not supported yet for DMR clients".into(),
            ));
        }

        let mut endpoint = String::new();
        let mut engine = String::new();
        let mut verify_via_api = false;

        // Skip docker model status query when BaseURL is explicitly provided
        // or MODEL_RUNNER_HOST selects the endpoint. This avoids unnecessary
        // exec calls and speeds up tests/CI scenarios.
        if catalog::is_default_endpoint("dmr", &cfg.base_url) {
            if global.disable_auto_pull() {
                // Never download: verify availability through the read-only API below.
                verify_via_api = true;
            }
            if std::env::var("MODEL_RUNNER_HOST").map_or(true, |h| h.is_empty()) {
                match docker_model_endpoint_and_engine(ctx).await {
                    Ok((ep, eng)) => {
                        endpoint = ep;
                        engine = eng;
                        if !global.disable_auto_pull() {
                            if let Err(err) =
                                pull_docker_model_if_needed(ctx, &cfg.model).await
                            {
                                tracing::debug!(error = %err, "docker model pull failed");
                                return Err(err);
                            }
                        }
                    }
                    Err(err) => {
                        let text = err.to_string();
                        if is_not_installed_error(&text) {
                            tracing::debug!(error = %text, "docker model status query failed");
                            return Err(err_not_installed());
                        }
                        if has_docker_connection(ctx) {
                            return Err(Error::Other(anyhow::Error::new(err)));
                        }
                        // The `docker model` CLI is unusable (broken plugin, docker not on
                        // PATH, ...) but the DMR endpoint may still be up: check model
                        // availability through the HTTP API below so a missing model fails
                        // here instead of as a raw HTTP 404 at message time.
                        tracing::error!(error = %text, "docker model status query failed");
                        verify_via_api = true;
                    }
                }
            }
        }

        let (base_url, http) = resolve_base_url(ctx, Some(&cfg), &endpoint).await;
        // Go falls back to a bare http.Client when nil; an RU HttpClient is
        // always ready.
        let http = http.unwrap_or_else(HttpClient::new);

        // Check availability before installing the inference transport wrapper so
        // setup preflight cannot be rejected by an inference-only wrapper.
        if verify_via_api {
            check_model_available(ctx, &http, &base_url, &cfg.model).await?;
        }
        // Keeps provider error details the SDK would otherwise drop.
        let http = http.with_middleware(Arc::new(oaistream::ErrorBodyMiddleware));
        // A custom transport (e.g. the Docker Unix socket) must also be used by
        // the OpenAI adapter, not just the direct HTTP calls. Applying the wrapper
        // here also covers direct mode, where DMR builds its own client.
        let http = global.wrap_transport(http);

        let parsed = parse_dmr_provider_opts(&engine, Some(&cfg))?;
        let backend = build_configure_backend_config(
            parsed.context_size,
            &parsed.runtime_flags,
            parsed.spec_opts.as_ref(),
            parsed.llama_cpp.as_ref(),
            parsed.vllm.as_ref(),
            parsed.keep_alive.as_deref(),
        );
        tracing::debug!(
            model = %cfg.model,
            engine = %engine,
            context_size = ?parsed.context_size,
            runtime_flags = ?parsed.runtime_flags,
            raw_runtime_flags = %parsed.raw_runtime_flags,
            mode = ?parsed.mode,
            keep_alive = ?parsed.keep_alive,
            speculative = ?parsed.spec_opts,
            llamacpp = ?parsed.llama_cpp,
            vllm = ?parsed.vllm,
            "DMR provider_opts parsed"
        );
        // Skip model configuration for title-generation and compaction clones to
        // avoid reconfiguring the model with different settings (e.g., smaller
        // max_tokens) that would affect the main agent. It is local-only, so
        // gateway mode skips it too.
        if !global.generating_title() && !global.compacting() {
            if let Err(err) = configure_model(
                ctx,
                &http,
                &base_url,
                &cfg.model,
                &backend,
                parsed.mode.as_deref(),
                &parsed.raw_runtime_flags,
            )
            .await
            {
                tracing::debug!(error = %err, "model configure via API skipped or failed");
            }
        }

        tracing::debug!(model = %cfg.model, base_url = %base_url, "DMR client created successfully");
        Ok(Self {
            cfg: Config::new(cfg, global, env, base_url),
            http,
            engine,
            attachment_caps: modelinfo::caps_with(
                parsed.supports_images,
                parsed.supports_pdf,
                false,
                false,
            ),
        })
    }

    /// Go `convertMessages`: converts chat messages to OpenAI format and
    /// merges consecutive system/user messages, which is needed by some local
    /// models run by DMR.
    ///
    /// Attachment capabilities are injected explicitly from provider_opts
    /// rather than resolved from models.dev: DMR is not a models.dev
    /// provider, so a store lookup would always miss and silently drop
    /// image/PDF attachments.
    pub(crate) fn convert_messages(
        &self,
        messages: &[Message],
    ) -> Vec<oaistream::types::ChatMessage> {
        // Attachment capabilities default to those declared in provider_opts;
        // an explicit config capabilities override, when present, takes
        // precedence (issue #2741).
        let mut caps = self.attachment_caps;
        if let Some(override_caps) = self.cfg.caps_override() {
            caps = modelinfo::caps_with(
                override_caps.image,
                override_caps.pdf,
                override_caps.audio,
                override_caps.video,
            );
        }
        // Chat Completions reasoning replay defaults on;
        // provider_opts.replay_reasoning: false opts out.
        let messages = if oaistream::replay_reasoning(&self.cfg.model_config.provider_opts) {
            std::borrow::Cow::Borrowed(messages)
        } else {
            oaistream::without_replayed_reasoning(messages)
        };
        let converted = oaistream::convert_messages(&messages, &caps);
        oaistream::merge_consecutive_messages(&converted)
    }

    /// Go `CreateChatCompletionStream` request body (Chat Completions path).
    pub fn build_chat_request(&self, messages: &[Message], tools: &[Tool]) -> Result<Value> {
        if messages.is_empty() {
            return Err(Error::Provider("at least one message is required".into()));
        }
        let c = &self.cfg.model_config;
        let o = &self.cfg.model_options;

        let mut body = Map::new();
        body.insert("model".into(), json!(c.model));
        body.insert(
            "messages".into(),
            serde_json::to_value(self.convert_messages(messages))?,
        );
        body.insert("stream".into(), json!(true));
        body.insert(
            "stream_options".into(),
            json!({"include_usage": self.cfg.track_usage_enabled()}),
        );

        for (k, v) in [
            ("temperature", c.temperature),
            ("top_p", c.top_p),
            ("frequency_penalty", c.frequency_penalty),
            ("presence_penalty", c.presence_penalty),
        ] {
            if let Some(v) = v {
                body.insert(k.into(), json!(v));
            }
        }
        // Go sends a configured MaxTokens as-is: no >0 filter and no context
        // window clamping (unlike the OpenAI provider).
        if let Some(m) = c.max_tokens {
            body.insert("max_tokens".into(), json!(m));
        }

        if !tools.is_empty() {
            let mut list = Vec::with_capacity(tools.len());
            for tool in tools {
                let params = convert_parameters_to_schema(&tool.parameters).map_err(|e| {
                    Error::Other(anyhow::anyhow!(
                        "failed to convert tool parameters to DMR schema for tool {}: {e}",
                        tool.name
                    ))
                })?;
                // Go additionally rejects converted parameters that are not a
                // map; the RU schema conversion always yields an object.

                // DMR requires the `description` key to be present; ensure a
                // non-empty value.
                // NOTE(krissetto): workaround, remove when fixed upstream, this
                // shouldn't be necessary.
                let description = if tool.description.is_empty() {
                    format!("Function {}", tool.name)
                } else {
                    tool.description.clone()
                };
                list.push(json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": description,
                        "parameters": params,
                    }
                }));
            }
            body.insert("tools".into(), Value::Array(list));

            // Only set ParallelToolCalls when tools are present; matches
            // OpenAI provider behavior.
            if let Some(p) = c.parallel_tool_calls {
                body.insert("parallel_tool_calls".into(), json!(p));
            }
        }

        // Collect per-request extra JSON fields. SetExtraFields replaces the
        // map wholesale, so merge all contributors before a single Set call.
        let mut extra_fields: Map<String, Value> = Map::new();

        // NoThinking: disable reasoning at the chat-template level. llama.cpp
        // and vLLM both honor chat_template_kwargs.enable_thinking=false for
        // Qwen3 / Hermes / DeepSeek-R1 style templates; other engines ignore
        // unknown keys.
        //
        // When the caller has also set a small MaxTokens (e.g. session title
        // generation sets max_tokens=20), raise it to
        // noThinkingMinOutputTokens so any residual reasoning tokens the
        // engine/template still emits can't starve the visible output. The
        // nil-guard is intentional: if MaxTokens is unset the caller has
        // imposed no cap, so there is nothing to floor and we leave
        // max_tokens off the request (letting the engine use its own output
        // budget).
        if o.no_thinking() {
            extra_fields.insert(
                "chat_template_kwargs".into(),
                json!({"enable_thinking": false}),
            );
            if c.max_tokens.is_some_and(|m| m < NO_THINKING_MIN_OUTPUT_TOKENS) {
                body.insert("max_tokens".into(), json!(NO_THINKING_MIN_OUTPUT_TOKENS));
            }
        }

        // vLLM-specific per-request fields (e.g. thinking_token_budget).
        if self.engine == ENGINE_VLLM {
            if let Some(Value::Object(fields)) = build_vllm_request_fields(Some(c)) {
                extra_fields.extend(fields);
            }
        }

        providerutil::merge_extra_body(&mut extra_fields, &c.provider_opts)
            .map_err(|e| Error::Other(anyhow::anyhow!(e)))?;
        if !extra_fields.is_empty() {
            body.extend(extra_fields);
        }

        // Go debug-logs the marshaled request with attachment content
        // redacted; RU httpclient has no per-request debug logging.
        if let Some(so) = o.structured_output() {
            body.insert(
                "response_format".into(),
                json!({
                    "type": "json_schema",
                    "json_schema": {
                        "name": so.name,
                        "description": so.description,
                        "schema": so.schema,
                        "strict": so.strict,
                    }
                }),
            );
        }

        Ok(Value::Object(body))
    }

    /// Go `CreateChatCompletionStream` request path: POSTs the Chat
    /// Completions body and adapts the SSE response. DMR needs no auth
    /// (Go `option.WithAPIKey("")`).
    async fn create_chat_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream> {
        let body = self.build_chat_request(messages, tools)?;
        let req = self.build_post("chat/completions", &body)?;
        let resp = self.send(ctx, req).await?;
        let events = oaistream::events_from_response(resp);
        Ok(oaistream::StreamAdapter::new(events, self.cfg.track_usage_enabled()).into_stream())
    }

    /// Go `ContextWindow`: resolves the engine context window from the
    /// runner's per-model configuration.
    pub async fn context_window(&self, ctx: &Context) -> Result<i64> {
        super::context::context_window(
            ctx,
            &self.http,
            &self.cfg.base_url,
            &self.cfg.model_config.model,
            &self.cfg.model_config.provider_opts,
            self.cfg.model_options.gateway(),
        )
        .await
    }

    /// Builds a streaming POST against the Chat Completions path.
    pub(crate) fn build_post(&self, path: &str, body: &Value) -> Result<reqwest::Request> {
        let url = format!("{}/{}", self.cfg.base_url.trim_end_matches('/'), path);
        self.http
            .inner()
            .post(url)
            .header(http::header::CONTENT_TYPE, "application/json")
            .header(http::header::ACCEPT, "text/event-stream")
            .body(serde_json::to_vec(body)?)
            .build()
            .map_err(|e| Error::Provider(e.to_string()))
    }

    /// Sends `req`; a non-2xx response becomes a wrapped status error.
    pub(crate) async fn send(
        &self,
        ctx: &Context,
        req: reqwest::Request,
    ) -> Result<reqwest::Response> {
        let method = req.method().to_string();
        let url = req.url().to_string();
        let policy = if self.cfg.model_options.generating_title() {
            // Disable retries so one-shot title generation stays within its
            // call budget.
            RetryPolicy::none()
        } else {
            RetryPolicy::default()
        };
        let resp = self.http.send(ctx, req, policy).await?;
        let status = resp.status().as_u16();
        if status >= 400 {
            let headers = resp.headers().clone();
            let body = resp.bytes().await.unwrap_or_default();
            return Err(oaistream::wrap_http_error(
                &method, &url, status, &headers, &body,
            ));
        }
        Ok(resp)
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

    // Go asserts these interfaces where embeddings/rerank are consumed
    // (`p.(EmbeddingProvider)` etc.); DMR implements all three natively.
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
        tracing::debug!(
            model = %self.cfg.model_config.model,
            message_count = messages.len(),
            tool_count = tools.len(),
            base_url = %self.cfg.base_url,
            "Creating DMR chat completion stream"
        );
        self.create_chat_stream(ctx, messages, tools).await
    }
}

impl ModelProvider for Client {
    fn base_config(&self) -> &Config {
        &self.cfg
    }
    fn set_dispatch_config(&mut self, cfg: ModelConfig) {
        self.cfg.dispatch_config = Some(cfg);
    }
    fn set_provider_rebuilder(&mut self, rebuild: crate::provider::contracts::RebuildProviderFn) {
        self.cfg.rebuild_provider = Some(rebuild);
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Go `embed.go` `CreateEmbedding` (method on `*Client`).
#[async_trait]
impl EmbeddingProvider for Client {
    async fn create_embedding(&self, ctx: &Context, text: &str) -> Result<EmbeddingResult> {
        super::embed::create_embedding(
            ctx,
            &self.http,
            &self.cfg.base_url,
            &self.cfg.model_config.model,
            text,
        )
        .await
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
        super::embed::create_batch_embedding(
            ctx,
            &self.http,
            &self.cfg.base_url,
            &self.cfg.model_config.model,
            texts,
        )
        .await
    }
}

/// Go `embed.go` `Rerank` (method on `*Client`).
#[async_trait]
impl RerankingProvider for Client {
    async fn rerank(
        &self,
        ctx: &Context,
        query: &str,
        documents: &[Document],
        criteria: &str,
    ) -> Result<Vec<f64>> {
        super::embed::rerank(
            ctx,
            &self.http,
            &self.cfg.base_url,
            &self.cfg.model_config.model,
            query,
            documents,
            criteria,
        )
        .await
    }
}

#[cfg(test)]
mod tests;