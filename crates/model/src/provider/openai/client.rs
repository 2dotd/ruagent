//! Port of `provider/openai/client.go`: client construction (auth, base URL,
//! headers, query params) and the Chat Completions streaming path.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::{Arc, Once};

use async_trait::async_trait;
use ruagent_core::chat::{Message, MessageRole};
use ruagent_core::provider::{
    BatchEmbeddingProvider, EmbeddingProvider, MessageStream, ModelId, Provider,
};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};
use serde_json::{json, Map, Value};

use super::chatgpt::{
    chatgpt_auth_middleware, chatgpt_token_source, ChatGPTHeaderInjector, CHATGPT_WS_BETA_HEADER,
};
use super::headers::build_header_map;
use super::prompt_cache::{mark_chat_cache_breakpoint, sends_explicit_cache_breakpoints};
use super::schema::convert_parameters_to_schema;
use crate::config::{environment, ModelConfig, ThinkingBudget};
use crate::effort;
use crate::httpclient::{HttpClient, HttpError, HttpResult, Middleware, Next, RetryPolicy};
use crate::modelinfo;
use crate::provider::base;
use crate::provider::catalog;
use crate::provider::contracts::{Config, ModelProvider};
use crate::provider::modelsgateway;
use crate::provider::oaistream;
use crate::provider::options::{self, Opt, TokenSource};
use crate::provider::providerutil;

pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

/// Go `noThinkingMinOutputTokens`.
pub const NO_THINKING_MIN_OUTPUT_TOKENS: i64 = 256;

const CHATGPT_PROVIDER: &str = "chatgpt";

/// Go `openai.Client`.
pub struct Client {
    pub(crate) cfg: Config,
    pub(crate) http: HttpClient,
    /// Construction-time bearer key (Go `option.WithAPIKey`); per-request
    /// token sources are a middleware instead.
    api_key: Option<String>,
    query: Vec<(String, String)>,
    warn_thinking_ignored: Once,
    /// Created eagerly when `transport: websocket` can be honoured.
    pub(crate) ws_pool: Option<super::ws::WsPool>,
    /// Gateway-mode request target (Go sets the SDK BaseURL to
    /// `connection.BaseURL` while `Config.BaseURL` keeps the resolved
    /// endpoint); `None` outside gateway mode.
    gateway_base_url: Option<String>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("openai::Client")
            .field("model", &self.cfg.model_config.model)
            .field("base_url", &self.cfg.base_url)
            .finish_non_exhaustive()
    }
}

/// Go `tokenAuthMiddleware`: resolves the bearer token on every request.
struct TokenAuthMiddleware(TokenSource);

#[async_trait]
impl Middleware for TokenAuthMiddleware {
    async fn handle(&self, ctx: &Context, mut req: reqwest::Request, next: Next<'_>) -> HttpResult {
        let token = (self.0)(ctx).await.map_err(HttpError::Other)?;
        let value = format!("Bearer {token}")
            .parse()
            .map_err(|e: http::header::InvalidHeaderValue| HttpError::Other(e.to_string()))?;
        req.headers_mut().insert(http::header::AUTHORIZATION, value);
        next.run(ctx, req).await
    }
}

pub(crate) fn is_chatgpt_provider(cfg: &ModelConfig) -> bool {
    cfg.provider == CHATGPT_PROVIDER
}

/// Go `getAPIType`: a non-string value is ignored.
pub fn get_api_type(cfg: &ModelConfig) -> &str {
    cfg.provider_opts
        .get("api_type")
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// Go `isCustomProvider`: custom providers carry `api_type`.
pub fn is_custom_provider(cfg: &ModelConfig) -> bool {
    !get_api_type(cfg).is_empty()
}

/// Go `isKeylessAlias`: a built-in alias without credentials (e.g. ollama).
pub fn is_keyless_alias(cfg: &ModelConfig) -> bool {
    catalog::find(&cfg.provider).is_some_and(|p| p.token_env_vars.is_empty())
}

/// Go `autoSelectsResponsesAPI`.
pub fn auto_selects_responses_api(provider: &str) -> bool {
    catalog::lookup(provider).auto_responses
}

/// Go `shouldMergeConsecutiveMessages`.
pub fn should_merge_consecutive_messages(cfg: &ModelConfig) -> bool {
    if get_api_type(cfg) == "openai_chatcompletions" {
        return true;
    }
    if cfg.provider == "openai" && !catalog::is_default_endpoint(&cfg.provider, &cfg.base_url) {
        return true;
    }
    catalog::lookup(&cfg.provider).merge_consecutive_messages
}

/// Go `authTokenForTokenKey`: the first non-empty catalog alternative wins.
async fn auth_token_for_token_key(
    cfg: &ModelConfig,
    env: &dyn environment::Provider,
) -> (String, String) {
    for key in catalog::token_keys(&cfg.provider, &cfg.token_key) {
        if let Some(t) = env.get(&key).await.filter(|t| !t.is_empty()) {
            return (t, key);
        }
    }
    (String::new(), cfg.token_key.clone())
}

/// Go `clampMaxTokens` (#3387): leave 1024 tokens of prompt headroom.
pub fn clamp_max_tokens(configured: i64, window: i64, model: &str) -> i64 {
    if window <= 0 {
        return configured;
    }
    let capped = (window - 1024).max(1);
    if configured > capped {
        tracing::warn!(
            configured,
            clamped = capped,
            context_window = window,
            model,
            see = "https://github.com/docker/docker-agent/issues/3387",
            "max_tokens exceeds the context window minus headroom; clamping to leave room for the prompt"
        );
        return capped;
    }
    configured
}

/// Go `sendsRealNoneEffort`: "none" only reaches a genuine OpenAI endpoint.
pub fn sends_real_none_effort(cfg: &ModelConfig, openai_vendor: bool) -> bool {
    modelinfo::openai_supports_none_effort(&cfg.model)
        && (modelinfo::is_openai_vendor(&cfg.provider, &cfg.model) || openai_vendor)
}

/// Go `openAIReasoningEffort`.
pub fn openai_reasoning_effort(b: &ThinkingBudget) -> Result<String> {
    let err = || {
        Error::Provider(format!(
            "OpenAI reasoning models require a string thinking_budget ({}), got effort: '{}', tokens: '{}'",
            effort::valid_names(),
            b.effort,
            b.tokens
        ))
    };
    let l = b.effort_level().ok_or_else(err)?;
    effort::for_openai(l).map(str::to_owned).ok_or_else(err)
}

/// Go `geminiChatReasoningEffort`: Gemini 3+ thinking levels over the
/// OpenAI-compatible endpoint. `None` means send nothing (a bare `adaptive`
/// budget keeps the model's own default); "none" maps to "low", since these
/// models cannot turn thinking off.
pub fn gemini_chat_reasoning_effort(model: &str, b: &ThinkingBudget) -> Result<Option<String>> {
    let err = || {
        Error::Provider(format!(
            "gemini 3+ models require a string thinking_budget ({}), got effort: {:?}, tokens: {}",
            effort::valid_names(),
            b.effort,
            b.tokens
        ))
    };
    let level = if b.is_adaptive() {
        let norm = b.effort.trim().to_lowercase();
        let Some(sub) = norm.strip_prefix("adaptive/") else {
            return Ok(None);
        };
        effort::parse(sub)
    } else {
        b.effort_level()
    }
    .ok_or_else(err)?;
    if level == effort::Level::None {
        return Ok(Some(effort::Level::Low.as_str().to_owned()));
    }
    let clamped = effort::clamp(&modelinfo::supported_thinking_levels("google", model), level);
    effort::for_gemini(clamped)
        .map(|s| Some(s.to_owned()))
        .ok_or_else(err)
}

/// Go `serviceTier`: tier validation is left to the API.
pub fn service_tier(opts: &BTreeMap<String, Value>) -> String {
    match opts.get("service_tier") {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => {
            tracing::debug!(value = %other, "OpenAI provider_opts: service_tier must be a string, ignoring");
            String::new()
        }
    }
}

/// Go `applyChatProviderOpts`: sampling keys (seed natively) then
/// `extra_body`; extras override same-named fields like `SetExtraFields`.
pub fn apply_chat_provider_opts(
    body: &mut Map<String, Value>,
    opts: &BTreeMap<String, Value>,
) -> Result<()> {
    if opts.is_empty() {
        return Ok(());
    }
    let mut extras = Map::new();
    for key in providerutil::sampling_provider_opts_keys() {
        if key == "seed" {
            if let Some(v) = providerutil::get_provider_opt_int64(opts, key) {
                body.insert("seed".into(), json!(v));
            }
            continue;
        }
        if let Some(n) = providerutil::get_provider_opt_number(opts, key) {
            extras.insert(key.into(), Value::Number(n));
        }
    }
    providerutil::merge_extra_body(&mut extras, opts).map_err(Error::Provider)?;
    for (k, v) in extras {
        body.insert(k, v);
    }
    Ok(())
}

/// Go `claudeSchemaInstruction`.
pub fn claude_schema_instruction(so: &crate::config::StructuredOutput) -> Result<String> {
    let schema = serde_json::to_string(&so.schema).map_err(|e| {
        Error::Provider(format!(
            "failed to serialize structured output schema {:?}: {e}",
            so.name
        ))
    })?;
    let mut s = String::from(
        "Your entire reply MUST be a single JSON object that validates against this JSON schema:",
    );
    if !so.name.is_empty() {
        s.push_str(&format!("\nSchema name: {}", so.name));
    }
    if !so.description.is_empty() {
        s.push_str(&format!("\nSchema description: {}", so.description));
    }
    s.push_str(&format!("\n\n{schema}\n\n"));
    s.push_str("Output raw JSON only: no Markdown formatting, no code fences, no explanations, and no text before or after the JSON object.");
    Ok(s)
}

/// Go `getTransport`: "sse" (default) or "websocket".
pub fn get_transport(cfg: &ModelConfig) -> String {
    cfg.provider_opts
        .get("transport")
        .and_then(Value::as_str)
        .map_or_else(|| "sse".to_owned(), str::to_lowercase)
}

/// Go `webSocketEnabled`: WebSocket dials bypass the HTTP middleware chain,
/// so SSE is used behind a gateway, a transport wrapper, for titles, and
/// for OpenCode, whose session header needs the RoundTripper.
pub fn web_socket_enabled(cfg: &ModelConfig, opts: &options::ModelOptions) -> bool {
    get_transport(cfg) == "websocket"
        && opts.gateway().is_empty()
        && opts.transport_wrapper().is_none()
        && !opts.generating_title()
        && !base::is_opencode_provider(cfg)
}

/// Go `buildWSHeaderFn`: same auth as the HTTP client plus custom headers.
fn ws_header_fn(
    cfg: &ModelConfig,
    api_key: Option<String>,
    source: Option<TokenSource>,
) -> super::ws::HeaderFn {
    let headers = build_header_map(cfg);
    Arc::new(move |ctx: &Context| {
        let (headers, api_key, source, ctx) = (
            headers.clone(),
            api_key.clone(),
            source.clone(),
            ctx.clone(),
        );
        Box::pin(async move {
            let key = match source {
                Some(s) => Some(s(&ctx).await.map_err(Error::Provider)?),
                None => api_key,
            };
            let mut h: Vec<(String, String)> = Vec::new();
            if let Some(k) = key.filter(|k| !k.is_empty()) {
                h.push(("Authorization".into(), format!("Bearer {k}")));
            }
            h.extend(headers);
            Ok(h)
        })
    })
}

fn chatgpt_ws_header_fn(
    cfg: &ModelConfig,
    injector: Arc<ChatGPTHeaderInjector>,
) -> super::ws::HeaderFn {
    let headers: Vec<(String, String)> = build_header_map(cfg).into_iter().collect();
    Arc::new(move |ctx: &Context| {
        let (mut headers, injector, ctx) = (headers.clone(), injector.clone(), ctx.clone());
        Box::pin(async move {
            injector
                .apply(&ctx, &mut headers, CHATGPT_WS_BETA_HEADER)
                .await
                .map_err(Error::Provider)?;
            Ok(headers)
        })
    })
}

impl Client {
    /// Go `NewClient`.
    pub async fn new(
        ctx: &Context,
        cfg: ModelConfig,
        env: Arc<dyn environment::Provider>,
        opts: Vec<Opt>,
    ) -> Result<Self> {
        let global = options::apply(&opts);
        if !global.gateway().is_empty() {
            // Go openai/client.go gateway branch: the Docker gateway owns the
            // transport; the SDK base URL becomes the proxied gateway URL.
            let gateway = global.gateway();
            modelsgateway::gateway::verify_docker_gateway_auth(Some(&env), gateway).await?;
            let conn = modelsgateway::gateway::new_gateway_client(
                Some(env.clone()),
                gateway,
                DEFAULT_BASE_URL,
                "/v1/",
                &cfg,
                Some(&global),
                vec![],
            )
            .await?;
            let mut http = conn.http_client;
            // Keeps provider error details the SDK would otherwise drop.
            http = http.with_middleware(Arc::new(oaistream::ErrorBodyMiddleware));
            let ws_enabled = web_socket_enabled(&cfg, &global);
            let ws_header_fn = ws_enabled.then(|| {
                ws_header_fn(
                    &cfg,
                    (!conn.auth_token.is_empty()).then(|| conn.auth_token.clone()),
                    global.token_source().cloned(),
                )
            });
            tracing::debug!(model = %cfg.model, "OpenAI client created successfully");
            let ws_pool = ws_header_fn
                .map(|f| super::ws::WsPool::new(super::ws::http_to_ws_url(&conn.base_url), f));
            return Ok(Self {
                // Go keeps `Config.BaseURL` at the resolved endpoint even in
                // gateway mode (`resolvedBaseURL` stays the default because
                // the user base_url is only honoured outside the gateway
                // branch); only the SDK request target is the gateway URL.
                cfg: Config::new(cfg, global, env, DEFAULT_BASE_URL),
                http,
                // Go sets the API key only when the token is non-empty (or the
                // alias is keyless, where the empty key disables the SDK's
                // OPENAI_API_KEY fallback — no fallback exists here).
                api_key: (!conn.auth_token.is_empty()).then_some(conn.auth_token),
                // The gateway branch builds fresh SDK options: no catalog
                // query params ride along.
                query: Vec::new(),
                warn_thinking_ignored: Once::new(),
                ws_pool,
                gateway_base_url: Some(conn.base_url),
            });
        }
        let os_base = std::env::var("OPENAI_BASE_URL").unwrap_or_default();
        let base_url = [cfg.base_url.as_str(), os_base.as_str()]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or(DEFAULT_BASE_URL)
            .to_owned();

        let mut http = HttpClient::new();
        let mut api_key = None;
        let mut chatgpt_auth = None;
        if is_chatgpt_provider(&cfg) {
            let interactive_login = global.defer_chatgpt_auth();
            let trusted = catalog::is_chatgpt_login_endpoint(&base_url);
            let allow_stored = trusted
                && (!interactive_login
                    || !super::chatgpt::uses_custom_chatgpt_token_key(&cfg.token_key));
            let source =
                chatgpt_token_source(env.clone(), &cfg.token_key, interactive_login, allow_stored);
            if !interactive_login || !allow_stored {
                source(ctx).await.map_err(Error::Provider)?;
            }
            let injector = Arc::new(ChatGPTHeaderInjector::new(source));
            http = http.with_middleware(Arc::new(chatgpt_auth_middleware(injector.clone())));
            chatgpt_auth = Some(injector);
        } else if let Some(source) = global.token_source() {
            source(ctx)
                .await
                .map_err(|e| Error::Provider(format!("resolving access token: {e}")))?;
            http = http.with_middleware(Arc::new(TokenAuthMiddleware(source.clone())));
        } else if !cfg.token_key.is_empty() {
            let (token, key) = auth_token_for_token_key(&cfg, env.as_ref()).await;
            if token.is_empty() {
                return Err(Error::Provider(format!(
                    "{} environment variable is required",
                    catalog::token_keys(&cfg.provider, &key).join(" or ")
                )));
            }
            api_key = Some(token);
        } else if is_custom_provider(&cfg) {
            tracing::debug!(provider = %cfg.provider, base_url = %cfg.base_url, "Custom provider with no token_key, sending requests without authentication");
        } else if is_keyless_alias(&cfg) {
            // No key: the SDK's OPENAI_API_KEY fallback is disabled.
        } else {
            // The env chain resolves secret references (op://…); the SDK's
            // os.Getenv fallback only applies when the chain has nothing.
            api_key = env
                .get("OPENAI_API_KEY")
                .await
                .filter(|k| !k.is_empty())
                .or_else(|| {
                    std::env::var("OPENAI_API_KEY")
                        .ok()
                        .filter(|k| !k.is_empty())
                });
        }

        let ws_enabled = web_socket_enabled(&cfg, &global);
        let ws_header_fn = ws_enabled.then(|| match &chatgpt_auth {
            Some(auth) => chatgpt_ws_header_fn(&cfg, auth.clone()),
            None => ws_header_fn(&cfg, api_key.clone(), global.token_source().cloned()),
        });
        let lookup = catalog::lookup(&cfg.provider);
        let query = lookup
            .query_params
            .iter()
            .filter_map(|(key, name)| {
                cfg.provider_opts
                    .get(key)
                    .and_then(Value::as_str)
                    .map(|v| (name.clone(), v.to_owned()))
            })
            .collect();

        // Keeps provider error details the SDK would otherwise drop.
        http = http.with_middleware(Arc::new(oaistream::ErrorBodyMiddleware));
        let http = global.wrap_transport(http);
        // Go `base.WrapOpenCodeSession(cfg, httpClient)`: installed after the
        // transport wrapper (outermost in the chain) so the wrapper sees the
        // session header on every request.
        let http = base::wrap_opencode_session(&cfg, http);

        tracing::debug!(model = %cfg.model, "OpenAI client created successfully");
        let ws_pool =
            ws_header_fn.map(|f| super::ws::WsPool::new(super::ws::http_to_ws_url(&base_url), f));
        Ok(Self {
            cfg: Config::new(cfg, global, env, base_url),
            http,
            api_key,
            query,
            warn_thinking_ignored: Once::new(),
            ws_pool,
            gateway_base_url: None,
        })
    }

    pub fn model_config(&self) -> &ModelConfig {
        &self.cfg.model_config
    }

    /// Go `endpointConfig`: endpoint checks also see OPENAI_BASE_URL.
    pub(crate) fn endpoint_config(&self) -> ModelConfig {
        let mut c = self.cfg.model_config.clone();
        c.base_url = self.cfg.endpoint().to_owned();
        c
    }

    pub(crate) fn endpoint_url(&self, path: &str) -> String {
        // Gateway mode: requests target the gateway URL (Go sets the SDK
        // BaseURL to `connection.BaseURL`) while `cfg.base_url` keeps the
        // resolved endpoint used by identity checks like merge gating.
        let base = self
            .gateway_base_url
            .as_deref()
            .unwrap_or(&self.cfg.base_url);
        format!("{}/{path}", base.trim_end_matches('/'))
    }

    /// Builds a POST with auth, custom headers and catalog query params.
    pub(crate) fn build_post(&self, path: &str, body: &Value) -> Result<reqwest::Request> {
        let mut rb = self
            .http
            .inner()
            .post(self.endpoint_url(path))
            .header(http::header::CONTENT_TYPE, "application/json")
            .header(http::header::ACCEPT, "text/event-stream")
            .body(serde_json::to_vec(body)?);
        if let Some(key) = &self.api_key {
            rb = rb.bearer_auth(key);
        }
        for (name, value) in build_header_map(&self.cfg.model_config) {
            rb = rb.header(name, value);
        }
        if !self.query.is_empty() {
            rb = rb.query(&self.query);
        }
        rb.build().map_err(|e| Error::Provider(e.to_string()))
    }

    /// Same as [`Self::build_post`] but for JSON APIs: the embeddings
    /// endpoint answers `application/json`, not an SSE stream.
    pub(crate) fn build_json_post(&self, path: &str, body: &Value) -> Result<reqwest::Request> {
        let mut rb = self
            .http
            .inner()
            .post(self.endpoint_url(path))
            .header(http::header::CONTENT_TYPE, "application/json")
            .header(http::header::ACCEPT, "application/json")
            .body(serde_json::to_vec(body)?);
        if let Some(key) = &self.api_key {
            rb = rb.bearer_auth(key);
        }
        for (name, value) in build_header_map(&self.cfg.model_config) {
            rb = rb.header(name, value);
        }
        if !self.query.is_empty() {
            rb = rb.query(&self.query);
        }
        rb.build().map_err(|e| Error::Provider(e.to_string()))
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
            // One-shot title generation stays within its call budget.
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

    pub(crate) fn caps(&self) -> modelinfo::ModelCapabilities {
        self.cfg.resolve_caps()
    }

    /// Go `contextLimit`.
    pub(crate) fn context_limit(&self) -> i64 {
        let n = self.cfg.model_config.declared_context_window();
        if n > 0 {
            return n;
        }
        modelinfo::context_limit(self.cfg.model_options.models_dev_store(), &self.cfg.id(), 0)
    }

    /// Go `usesGeminiReasoningEffort`.
    fn uses_gemini_reasoning_effort(&self) -> bool {
        modelinfo::uses_thinking_level(&self.cfg.model_config.model)
            && modelinfo::resolve_gemini_thinking_support(
                self.cfg.model_options.models_dev_store(),
                &self.cfg.id(),
                &self.cfg.model_config.model,
            )
    }

    pub(crate) fn warn_thinking_budget_ignored(&self) {
        self.warn_thinking_ignored.call_once(|| {
            tracing::warn!(model = %self.cfg.model_config.model, "OpenAI: thinking_budget is configured but this model does not support a reasoning effort parameter; the setting has no effect");
        });
    }

    /// Go `withClaudeSchemaInstruction`.
    pub(crate) fn with_claude_schema_instruction(&self, messages: &[Message]) -> Vec<Message> {
        let Some(so) = self.cfg.model_options.structured_output() else {
            return messages.to_vec();
        };
        if !modelinfo::is_claude(&self.cfg.id()) {
            return messages.to_vec();
        }
        let instruction = match claude_schema_instruction(so) {
            Ok(i) => i,
            Err(err) => {
                tracing::warn!(error = %err, "Skipping structured output schema instruction for Claude model");
                return messages.to_vec();
            }
        };
        let mut out = messages.to_vec();
        match out.first_mut() {
            Some(first) if first.role == MessageRole::System && first.multi_content.is_empty() => {
                first.content.push_str("\n\n");
                first.content.push_str(&instruction);
            }
            _ => out.insert(0, Message::system(instruction)),
        }
        out
    }

    /// Go `convertMessages` (Chat Completions). Explicit breakpoints win over
    /// the merge: merging would rewrite the boundaries the markers pin, and
    /// breakpoint endpoints accept several system messages.
    pub(crate) fn convert_messages(
        &self,
        messages: &[Message],
    ) -> Vec<oaistream::types::ChatMessage> {
        let messages = if oaistream::replay_reasoning(&self.cfg.model_config.provider_opts) {
            std::borrow::Cow::Borrowed(messages)
        } else {
            oaistream::without_replayed_reasoning(messages)
        };
        if sends_explicit_cache_breakpoints(
            &self.endpoint_config(),
            self.cfg.model_options.openai_vendor(),
        ) {
            let mut mark = |i: usize, items: &mut Vec<oaistream::types::ChatMessage>| {
                if messages[i].cache_control {
                    mark_chat_cache_breakpoint(items);
                }
            };
            return oaistream::convert_messages_with_transform(
                &messages,
                &self.caps(),
                Some(&mut mark),
            );
        }
        let converted = oaistream::convert_messages(&messages, &self.caps());
        if should_merge_consecutive_messages(&self.endpoint_config()) {
            oaistream::merge_consecutive_messages(&converted)
        } else {
            converted
        }
    }

    fn chat_tools_with_none_effort(&self) -> bool {
        let c = &self.cfg.model_config;
        if !modelinfo::openai_supports_chat_tools_with_none_effort(&c.model)
            || !sends_real_none_effort(c, self.cfg.model_options.openai_vendor())
        {
            return false;
        }
        let none = c
            .thinking_budget
            .as_ref()
            .and_then(ThinkingBudget::effort_level)
            == Some(effort::Level::None);
        self.cfg.model_options.no_thinking() || none
    }

    /// Go `CreateChatCompletionStream` request body (Chat Completions path).
    pub fn build_chat_request(&self, messages: &[Message], tools: &[Tool]) -> Result<Value> {
        if messages.is_empty() {
            return Err(Error::Provider("at least one message is required".into()));
        }
        let c = &self.cfg.model_config;
        let o = &self.cfg.model_options;
        let messages = self.with_claude_schema_instruction(messages);
        let tools = ruagent_core::schema::without_search_only(tools.to_vec());
        let track_usage = self.cfg.track_usage_enabled();

        let mut body = Map::new();
        body.insert("model".into(), json!(c.model));
        body.insert(
            "messages".into(),
            serde_json::to_value(self.convert_messages(&messages))?,
        );
        body.insert("stream".into(), json!(true));
        body.insert(
            "stream_options".into(),
            json!({"include_usage": track_usage}),
        );
        let tier = service_tier(&c.provider_opts);
        if !tier.is_empty() {
            body.insert("service_tier".into(), json!(tier));
        }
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
        let max_key = if modelinfo::supports_responses_api(&c.model) {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        if let Some(m) = c.max_tokens.filter(|m| *m > 0) {
            body.insert(
                max_key.into(),
                json!(clamp_max_tokens(m, self.context_limit(), &c.model)),
            );
        }

        if !tools.is_empty() {
            let mut list = Vec::with_capacity(tools.len());
            for tool in &tools {
                let (mut params, _) = convert_parameters_to_schema(&tool.parameters)?;
                ruagent_core::schema::ordered_schema_properties(&mut params);
                list.push(json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": params,
                    }
                }));
            }
            body.insert("tools".into(), Value::Array(list));
            // LiteLLM-style gateways reject tools without tool_choice.
            body.insert("tool_choice".into(), json!("auto"));
            if let Some(p) = c.parallel_tool_calls {
                body.insert("parallel_tool_calls".into(), json!(p));
            }
        }

        // reasoning_effort: o-series / gpt-5, and Gemini 3+ thinking levels.
        let has_override = o.no_thinking() || c.thinking_budget.is_some();
        let uses_openai = modelinfo::uses_reasoning_effort(&c.model);
        let uses_gemini = has_override && !uses_openai && self.uses_gemini_reasoning_effort();
        if has_override {
            if !uses_openai && !uses_gemini {
                if c.thinking_budget.as_ref().is_some_and(|b| !b.is_disabled()) {
                    self.warn_thinking_budget_ignored();
                }
            } else if !tools.is_empty()
                && modelinfo::openai_rejects_tools_with_reasoning_effort(&c.model)
                && !self.chat_tools_with_none_effort()
            {
                tracing::warn!(model = %c.model, "OpenAI: dropping reasoning_effort for a tools request forced onto Chat Completions; use api_type: openai_responses for tool calling on this model");
            } else if o.no_thinking() {
                let e = if sends_real_none_effort(c, o.openai_vendor()) {
                    "none"
                } else {
                    "low"
                };
                body.insert("reasoning_effort".into(), json!(e));
                if let Some(m) = c
                    .max_tokens
                    .filter(|m| *m > 0 && *m < NO_THINKING_MIN_OUTPUT_TOKENS)
                {
                    let _ = m;
                    body.insert(max_key.into(), json!(NO_THINKING_MIN_OUTPUT_TOKENS));
                }
            } else if let Some(b) = &c.thinking_budget {
                if uses_gemini {
                    if let Some(e) = gemini_chat_reasoning_effort(&c.model, b)? {
                        body.insert("reasoning_effort".into(), json!(e));
                    }
                } else {
                    body.insert(
                        "reasoning_effort".into(),
                        json!(openai_reasoning_effort(b)?),
                    );
                }
            }
        }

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

        apply_chat_provider_opts(&mut body, &c.provider_opts)?;
        Ok(Value::Object(body))
    }

    /// Go `CreateChatCompletionStream` dispatch: ChatGPT and `openai_responses`
    /// go to the Responses API, as do Responses-only models on auto providers.
    pub fn uses_responses_api(&self) -> bool {
        let c = &self.cfg.model_config;
        if is_chatgpt_provider(c) {
            return true;
        }
        match get_api_type(c) {
            "openai_responses" => true,
            "openai_chatcompletions" => false,
            _ => {
                auto_selects_responses_api(&c.provider)
                    && modelinfo::supports_responses_api(&c.model)
            }
        }
    }

    async fn create_chat_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream> {
        let body = self.build_chat_request(messages, tools)?;
        super::response_logging::log_chat_request(ctx, &body, messages);
        let req = self.build_post("chat/completions", &body)?;
        let resp = self.send(ctx, req).await?;
        let events = oaistream::events_from_response(resp);
        Ok(oaistream::StreamAdapter::new(events, self.cfg.track_usage_enabled()).into_stream())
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

    // Go asserts these interfaces where embeddings and reranking are consumed
    // (`p.(EmbeddingProvider)`, `p.(RerankingProvider)`).
    fn as_reranking(&self) -> Option<&dyn ruagent_core::provider::RerankingProvider> {
        Some(self)
    }
    fn as_embedding(&self) -> Option<&dyn EmbeddingProvider> {
        Some(self)
    }
    fn as_batch_embedding(&self) -> Option<&dyn BatchEmbeddingProvider> {
        Some(self)
    }

    async fn create_chat_completion_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream> {
        tracing::debug!(model = %self.cfg.model_config.model, message_count = messages.len(), tool_count = tools.len(), "Creating OpenAI chat completion stream");
        if self.uses_responses_api() {
            return self.create_response_stream(ctx, messages, tools).await;
        }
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

#[cfg(test)]
pub(crate) mod tests;
