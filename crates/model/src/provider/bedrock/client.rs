//! Port of `bedrock/client.go`: construction (bearer-only auth, validation)
//! and the Converse-Stream request path.
//!
//! Deviation: ruagent has no AWS credential chain (SigV4) in this build, so
//! the bearer token is mandatory and the AWS SDK client is replaced by a
//! plain POST to `{endpoint}/model/{modelId}/converse-stream` over the
//! docker-agent HTTP client (see awsconfig.rs for the credential gate).

use std::any::Any;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::chat::Message;
use ruagent_core::provider::{MessageStream, ModelId, Provider};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};
use serde_json::{json, Map, Value};

use super::adapter::StreamAdapter;
use super::awsconfig::{json_type_name, resolve_bearer_token, resolve_endpoint, resolve_region};
use super::convert::{convert_messages, convert_tool_config};
use super::eventstream::events_from_response;
use super::native_blocks::check_replayable_thinking;
use super::wrap::wrap_bedrock_error;
use crate::config::{environment, ModelConfig, ThinkingBudget};
use crate::effort;
use crate::httpclient::{HttpClient, RetryPolicy};
use crate::modelinfo;
use crate::provider::contracts::{Config, ModelProvider, RebuildProviderFn};
use crate::provider::options::{self, Opt};
#[cfg(test)]
use crate::provider::options::ModelOptions;
use crate::provider::providerutil;

/// Go `bedrock.Client`.
pub struct Client {
    pub(crate) cfg: Config,
    http: HttpClient,
    bearer_token: String,
    /// Resolved request endpoint root; `cfg.base_url` stays Go's (possibly
    /// empty) `BaseURL`.
    endpoint: String,
    /// Go `detectCachingSupport`: models.dev cost probe. The Rust Store has
    /// no Cost field, so this is always false at construction; tests set it
    /// directly.
    caching_supported: bool,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("bedrock::Client")
            .field("model", &self.cfg.model_config.model)
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Go `NewClient`.
    pub async fn new(
        _ctx: &Context,
        cfg: ModelConfig,
        env: Arc<dyn environment::Provider>,
        opts: Vec<Opt>,
    ) -> Result<Self> {
        if cfg.provider != "amazon-bedrock" {
            tracing::error!(
                actual_type = %cfg.provider,
                "Bedrock client creation failed: model type must be 'amazon-bedrock'"
            );
            return Err(Error::Provider(
                "model type must be 'amazon-bedrock'".into(),
            ));
        }
        if let Some(c5) = modelinfo::lookup_claude5(&cfg.model) {
            if c5.bedrock_mantle_only {
                let err = format!(
                    "amazon-bedrock: model \"{}\" is only available on Bedrock Mantle, which docker-agent does not support",
                    cfg.model
                );
                tracing::error!(error = %err, "Bedrock client creation failed");
                return Err(Error::Provider(err));
            }
        }
        if providerutil::has_provider_opt(&cfg.provider_opts, "fallbacks") {
            let err =
                "amazon-bedrock: fallbacks requires the Claude API and is not available on Bedrock";
            tracing::error!(error = err, "Bedrock client creation failed");
            return Err(Error::Provider(err.into()));
        }
        if let Some(raw) = cfg.provider_opts.get("thinking_prefix_mismatch") {
            if !matches!(raw, Value::String(s) if s == "error" || s == "drop_block") {
                return Err(Error::Provider(
                    "amazon-bedrock: thinking_prefix_mismatch must be error or drop_block".into(),
                ));
            }
        }

        let global = options::apply(&opts);
        let bearer_token = resolve_bearer_token(&cfg, env.as_ref()).await?;
        let http = global.wrap_transport(HttpClient::new());
        let region = resolve_region(&cfg, env.as_ref()).await;
        let endpoint = resolve_endpoint(&cfg, &region);
        tracing::debug!(
            model = %cfg.model,
            region = %region,
            caching_supported = false,
            "Bedrock client created successfully"
        );
        Ok(Self {
            cfg: Config::new(cfg, global, env, ""),
            http,
            bearer_token,
            endpoint,
            caching_supported: false,
        })
    }

    /// A client without credentials, like Go's `&Client{Config: …}` in tests.
    #[cfg(test)]
    pub(crate) fn bare(cfg: ModelConfig, opts: ModelOptions) -> Self {
        let env: Arc<dyn environment::Provider> = Arc::new(environment::MapEnvProvider::new(
            std::iter::empty::<(&str, &str)>(),
        ));
        Self {
            cfg: Config::new(cfg, opts, env, ""),
            http: HttpClient::new(),
            bearer_token: String::new(),
            endpoint: String::new(),
            caching_supported: false,
        }
    }

    /// Go `thinkingBudget`: the provider defaults turn a configured none into
    /// nil plus WithNoThinking; Claude 5.x thinks by default, so it gets the
    /// explicit none back.
    fn thinking_budget(&self) -> Option<ThinkingBudget> {
        if let Some(budget) = &self.cfg.model_config.thinking_budget {
            return Some(budget.clone());
        }
        if modelinfo::lookup_claude5(&self.cfg.model_config.model).is_some()
            && self.cfg.model_options.no_thinking()
        {
            return Some(ThinkingBudget::effort("none"));
        }
        None
    }

    /// Go `requestThinks`: reports whether the request sends, or defaults to,
    /// thinking.
    fn request_thinks(&self) -> bool {
        if self.thinking_budget().is_none() {
            return modelinfo::lookup_claude5(&self.cfg.model_config.model).is_some();
        }
        self.is_thinking_enabled()
    }

    /// Go `isThinkingEnabled`: mirrors the validation in
    /// [`Client::build_additional_model_request_fields`] without side effects,
    /// so it can safely gate the inference config.
    fn is_thinking_enabled(&self) -> bool {
        let Some(budget) = self.thinking_budget() else {
            return false;
        };
        if self.adaptive_thinking_effort().1 {
            return true;
        }
        let mut tokens = budget.tokens;
        if let Some(t) = budget.effort_tokens() {
            tokens = t;
        }
        if tokens < 1024 {
            return false;
        }
        if let Some(max_tokens) = self.cfg.model_config.max_tokens {
            if tokens >= max_tokens {
                return false;
            }
        }
        true
    }

    /// Go `adaptiveThinkingEffort`: the `output_config.effort` value when the
    /// request must use adaptive thinking (`thinking.type=adaptive`) instead
    /// of a token budget. An empty effort with ok=true means adaptive at the
    /// model's default effort (a token budget on a Claude 5.x model).
    fn adaptive_thinking_effort(&self) -> (String, bool) {
        let Some(budget) = self.thinking_budget() else {
            return (String::new(), false);
        };
        let c5 = modelinfo::lookup_claude5(&self.cfg.model_config.model);
        if budget.is_disabled() {
            if c5.as_ref().is_some_and(|m| !m.can_disable_thinking) {
                return ("low".into(), true);
            }
            return (String::new(), false);
        }
        if let Some(e) = budget.adaptive_effort() {
            return (e, true);
        }
        if !modelinfo::rejects_token_thinking(&self.cfg.model_config.model) {
            return (String::new(), false);
        }
        if let Some(level) = budget.effort_level() {
            return match effort::for_anthropic(level) {
                Some(s) => (s.to_owned(), true),
                None => (String::new(), false),
            };
        }
        if budget.tokens > 0 {
            if c5.is_some() {
                return (String::new(), true);
            }
            // Coerced token budget: adaptive's default effort.
            return ("high".into(), true);
        }
        (String::new(), false)
    }

    /// Go `interleavedThinkingEnabled`: defaults to true, matching the
    /// documented schema behavior.
    fn interleaved_thinking_enabled(&self) -> bool {
        match self
            .cfg
            .model_config
            .provider_opts
            .get("interleaved_thinking")
        {
            None => true,
            Some(Value::Bool(b)) => *b,
            Some(v) => {
                tracing::warn!(
                    key = "interleaved_thinking",
                    expected_type = "bool",
                    actual_type = json_type_name(v),
                    value = %v,
                    "Bedrock provider_opts type mismatch"
                );
                true
            }
        }
    }

    /// Go `promptCachingEnabled`.
    fn prompt_caching_enabled(&self) -> bool {
        if providerutil::get_provider_opt_bool(
            &self.cfg.model_config.provider_opts,
            "disable_prompt_caching",
        )
        .unwrap_or(false)
        {
            return false;
        }
        self.caching_supported
    }

    /// Go `buildAdditionalModelRequestFields`: configures Claude's extended
    /// thinking (reasoning) mode and forwards supported sampling parameters
    /// from provider_opts (e.g. top_k).
    fn build_additional_model_request_fields(&self) -> Option<Value> {
        let c = &self.cfg.model_config;
        let mut fields = Map::new();
        let claude5 = modelinfo::lookup_claude5(&c.model);
        let is_claude5 = claude5.is_some();

        // Forward top_k from provider_opts (Anthropic on Bedrock supports it)
        if let Some(top_k) = providerutil::get_provider_opt_int64(&c.provider_opts, "top_k") {
            if !is_claude5 && !self.is_thinking_enabled() {
                fields.insert("top_k".into(), json!(top_k));
                tracing::debug!(value = top_k, "Bedrock provider_opts: set top_k");
            }
        }

        if let Some(budget) = self.thinking_budget() {
            let (effort_str, adaptive) = self.adaptive_thinking_effort();
            if adaptive {
                if budget.tokens > 0 {
                    tracing::warn!(
                        model = %c.model,
                        thinking_budget_tokens = budget.tokens,
                        effort = %effort_str,
                        "Bedrock: model rejects token-based thinking budgets; switching to adaptive thinking, the token ceiling is not enforced"
                    );
                } else if !budget.is_adaptive() {
                    tracing::debug!(
                        model = %c.model,
                        thinking_budget = %budget.effort,
                        effort = %effort_str,
                        "Bedrock: model rejects token-based thinking; mapping effort level to adaptive thinking"
                    );
                } else if !modelinfo::rejects_token_thinking(&c.model) {
                    tracing::warn!(
                        model = %c.model,
                        "Bedrock: adaptive thinking is only supported by Claude Opus 4.6+; the request may be rejected"
                    );
                }
                tracing::debug!(effort = %effort_str, "Bedrock request using adaptive thinking");
                fields.insert("thinking".into(), json!({"type": "adaptive"}));
                if !effort_str.is_empty() {
                    fields.insert("output_config".into(), json!({"effort": effort_str}));
                }
            } else if budget.is_disabled() && is_claude5 {
                fields.insert("thinking".into(), json!({"type": "disabled"}));
            } else {
                let mut tokens = budget.tokens;
                if let Some(t) = budget.effort_tokens() {
                    tokens = t;
                }
                let mut valid = tokens > 0;
                if valid && tokens < 1024 {
                    tracing::warn!(
                        tokens,
                        "Bedrock thinking_budget below minimum (1024), ignoring"
                    );
                    valid = false;
                }
                if valid {
                    if let Some(max_tokens) = c.max_tokens {
                        if tokens >= max_tokens {
                            tracing::warn!(
                                thinking_budget = tokens,
                                max_tokens,
                                "Bedrock thinking_budget must be less than max_tokens, ignoring"
                            );
                            valid = false;
                        }
                    }
                }
                if valid {
                    tracing::debug!(
                        budget_tokens = tokens,
                        "Bedrock request using thinking_budget"
                    );
                    fields.insert(
                        "thinking".into(),
                        json!({"type": "enabled", "budget_tokens": tokens}),
                    );
                    if self.interleaved_thinking_enabled() {
                        fields.insert(
                            "anthropic_beta".into(),
                            json!(["interleaved-thinking-2025-05-14"]),
                        );
                        tracing::debug!("Bedrock request using interleaved thinking beta");
                    } else {
                        tracing::warn!(
                            "Bedrock thinking_budget is set but interleaved_thinking is explicitly disabled; the anthropic_beta header will not be sent, which may cause the thinking budget to be ignored"
                        );
                    }
                }
            }
        }

        if claude5.as_ref().is_some_and(|m| m.checks_thinking_prefix) {
            // Go reads fields["thinking"] as a map; absent or non-map reads as
            // not-ok, and the default-adaptive branch only fires with no
            // configured budget and no global no-thinking.
            let existing = matches!(fields.get("thinking"), Some(Value::Object(_)));
            if !existing
                && self.thinking_budget().is_none()
                && !self.cfg.model_options.no_thinking()
            {
                fields.insert("thinking".into(), json!({"type": "adaptive"}));
            }
            let is_adaptive = fields
                .get("thinking")
                .and_then(|v| v.get("type"))
                .and_then(Value::as_str)
                == Some("adaptive");
            if is_adaptive {
                let behavior = c
                    .provider_opts
                    .get("thinking_prefix_mismatch")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("drop_block");
                if let Some(obj) = fields.get_mut("thinking").and_then(|v| v.as_object_mut()) {
                    obj.insert(
                        "block_binding".into(),
                        json!({"prefix_mismatch_behavior": behavior}),
                    );
                }
                let mut betas = fields
                    .get("anthropic_beta")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                betas.push(json!("thinking-binding-controls-2026-08-01"));
                fields.insert("anthropic_beta".into(), Value::Array(betas));
            }
        }

        if fields.is_empty() {
            return None;
        }
        Some(Value::Object(fields))
    }

    /// Go `buildInferenceConfig`.
    fn build_inference_config(&self, thinking_enabled: bool) -> Value {
        let c = &self.cfg.model_config;
        let mut cfg_map = Map::new();
        if let Some(max_tokens) = c.max_tokens {
            if max_tokens > 0 {
                cfg_map.insert("maxTokens".into(), json!(max_tokens));
            }
        }
        // Temperature and TopP cannot be set when extended thinking is enabled
        // (Claude requires temperature=1.0 which is the default when thinking
        // is on). Claude 5.x rejects them in every mode.
        if modelinfo::lookup_claude5(&c.model).is_some() {
            if c.temperature.is_some() || c.top_p.is_some() {
                tracing::debug!(
                    model = %c.model,
                    "Bedrock: Claude 5.x rejects sampling parameters, ignoring temperature/top_p"
                );
            }
        } else if !thinking_enabled {
            if let Some(t) = c.temperature {
                cfg_map.insert("temperature".into(), json!(t));
            }
            if let Some(p) = c.top_p {
                cfg_map.insert("topP".into(), json!(p));
            }
        } else if c.temperature.is_some() || c.top_p.is_some() {
            tracing::debug!(
                "Bedrock extended thinking enabled, ignoring temperature/top_p settings"
            );
        }
        Value::Object(cfg_map)
    }

    /// Go `buildConverseStreamInput` as the Converse-Stream JSON body.
    pub fn build_request(&self, messages: &[Message], tools: &[Tool]) -> Value {
        let mut body = Map::new();
        body.insert("modelId".into(), json!(self.cfg.model_config.model));

        let enable_caching = self.prompt_caching_enabled();
        // Convert messages (excluding system) and compute the system blocks.
        let (converse_messages, system) = convert_messages(
            messages,
            &self.cfg.id(),
            self.cfg.model_options.models_dev_store(),
            self.cfg.caps_override().as_ref(),
            enable_caching,
            self.request_thinks(),
        );
        body.insert(
            "messages".into(),
            Value::Array(converse_messages.iter().map(|m| m.to_json()).collect()),
        );
        if !system.is_empty() {
            body.insert(
                "system".into(),
                Value::Array(system.iter().map(|b| b.to_json()).collect()),
            );
        }
        // Thinking presence drives the inference config.
        if let Some(fields) = self.build_additional_model_request_fields() {
            body.insert("additionalModelRequestFields".into(), fields);
        }
        body.insert(
            "inferenceConfig".into(),
            self.build_inference_config(self.is_thinking_enabled()),
        );
        if !tools.is_empty() {
            if let Some(tool_config) = convert_tool_config(tools, enable_caching) {
                body.insert("toolConfig".into(), tool_config);
            }
        }
        Value::Object(body)
    }

    fn retry_policy(&self) -> RetryPolicy {
        if self.cfg.model_options.generating_title() {
            // Go: RetryMaxAttempts = 1 — one-shot title generation stays
            // within its call budget.
            RetryPolicy::none()
        } else {
            RetryPolicy::default()
        }
    }

    /// Go `CreateChatCompletionStream`.
    async fn converse_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream> {
        tracing::debug!(
            model = %self.cfg.model_config.model,
            message_count = messages.len(),
            tool_count = tools.len(),
            "Creating Bedrock chat completion stream"
        );
        if messages.is_empty() {
            return Err(Error::Provider("at least one message is required".into()));
        }
        check_replayable_thinking(
            &self.cfg.model_config.model,
            self.request_thinks(),
            messages,
        )?;
        if modelinfo::lookup_claude5(&self.cfg.model_config.model).is_some()
            && providerutil::final_assistant_prefill(messages)
        {
            return Err(Error::Provider(format!(
                "{} does not accept a final assistant message (prefill)",
                self.cfg.model_config.model
            )));
        }

        let body = self.build_request(messages, tools);
        // The model id is path-segment raw (colons unescaped), matching the
        // Go SDK's URI builder.
        let url = format!(
            "{}/model/{}/converse-stream",
            self.endpoint.trim_end_matches('/'),
            self.cfg.model_config.model
        );
        let req = self
            .http
            .inner()
            .post(&url)
            .header(
                http::header::AUTHORIZATION,
                format!("Bearer {}", self.bearer_token),
            )
            .header(http::header::CONTENT_TYPE, "application/json")
            .header(http::header::ACCEPT, "application/vnd.amazon.eventstream")
            .body(serde_json::to_vec(&body)?)
            .build()
            .map_err(|e| Error::Provider(e.to_string()))?;

        let resp = match self.http.send(ctx, req, self.retry_policy()).await {
            Ok(resp) => resp,
            Err(err) => {
                // Go's non-ResponseError path: no HTTP status to carry.
                tracing::error!(error = %err, "Bedrock ConverseStream failed");
                return Err(wrap_bedrock_error(0, None, err.into()));
            }
        };
        let status = resp.status().as_u16();
        if status >= 400 {
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let body = resp.text().await.unwrap_or_default();
            let err = Error::Provider(format!(
                "bedrock converse stream failed: HTTP {status}: {body}"
            ));
            tracing::error!(error = %err, "Bedrock ConverseStream failed");
            return Err(wrap_bedrock_error(status, retry_after.as_deref(), err));
        }
        let events = events_from_response(resp);
        Ok(StreamAdapter::new(
            events,
            &self.cfg.model_config.model,
            self.cfg.track_usage_enabled(),
        )
        .into_stream())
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

    async fn create_chat_completion_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream> {
        self.converse_stream(ctx, messages, tools).await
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
