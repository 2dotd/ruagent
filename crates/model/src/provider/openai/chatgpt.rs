//! Port of `provider/openai/chatgpt.go`: ChatGPT Codex backend auth and the
//! stricter Responses API request policy for the `chatgpt` provider.
//!
//! The ChatGPT Codex backend authenticates with a ChatGPT account OAuth token
//! instead of an API key and requires Codex-specific request headers. See
//! `ruagent_platform::chatgpt` for the login flow and token refresh.
//!
//! Deviations from Go (tracked in docs/port/model.md):
//!
//! 1. The model crate's `environment` mirror has no `context.Context`, so Go's
//!    `environment.WithoutChatGPTLogin(ctx)` stripping (chatgpt.go:51) has no
//!    counterpart: a token source with `allow_stored == false` simply never
//!    consults the stored-login fallback, the only other login path in this
//!    crate. Callers must not hand it an env chain that resolves the ChatGPT
//!    login source when stored logins are disallowed.
//! 2. Go's tests redirect the credentials file through
//!    `chatgpt.SetCredentialsPathForTests`, a `#[cfg(test)]`-only seam inside
//!    the platform crate. The stored-login fallback is instead an injectable
//!    [`StoredTokenSource`], keeping the ports hermetic without touching a
//!    real credentials file.
//! 3. Go's `applyChatGPTResponsesPolicy` takes a `context.Context` only to
//!    attach values to its debug log; `tracing` has no counterpart, so the
//!    policy takes the request body alone.
//!
//! Pending wiring (see docs/port/model.md): the `chatgpt` branch of
//! `Client::new` — the trust computation via `catalog::is_chatgpt_login_endpoint`,
//! the construction-time probe unless `DeferChatGPTAuth` + `allow_stored`, and
//! installing [`chatgpt_auth_middleware`] — the [`apply_chatgpt_responses_policy`]
//! call from `create_response_stream`, and the ChatGPT branch of
//! `buildWSHeaderFn`. Until then this module is exercised from its tests.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::future::BoxFuture;
use ruagent_core::Context;
use ruagent_platform::chatgpt::{access_token, parse_claims, ORIGINATOR, TOKEN_ENV_VAR};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::config::environment;
use crate::httpclient::{HttpError, HttpResult, Middleware, Next};
use crate::provider::options::TokenSource;

/// Go `chatgptBetaHeader`.
pub const CHATGPT_BETA_HEADER: &str = "responses=experimental";
/// Go `chatgptWSBetaHeader`.
pub const CHATGPT_WS_BETA_HEADER: &str = "responses_websockets=2026-02-06";
/// Go `chatgptDefaultInstructions`: sent when the conversation carries no
/// system message — the Codex backend rejects requests without an
/// instructions field.
pub const CHATGPT_DEFAULT_INSTRUCTIONS: &str = "You are a helpful assistant.";

// Go `isChatGPTProvider` already lives with the other client predicates as
// `super::client::is_chatgpt_provider`.

/// Go `usesCustomChatGPTTokenKey`: anything but the built-in key.
pub fn uses_custom_chatgpt_token_key(key: &str) -> bool {
    !key.is_empty() && key != TOKEN_ENV_VAR
}

/// Seam for Go `chatgpt.AccessToken(ctx)`: the stored-login fallback used
/// when the environment does not carry the token (deviation 2).
pub type StoredTokenSource =
    Arc<dyn Fn(&Context) -> BoxFuture<'static, Result<String, String>> + Send + Sync>;

/// Go `chatgpt.AccessToken(ctx)`: the platform's stored ChatGPT login, with
/// transparent refresh.
pub fn default_stored_token_source() -> StoredTokenSource {
    Arc::new(|ctx: &Context| {
        let ctx = ctx.clone();
        Box::pin(async move { access_token(&ctx).await.map_err(|e| e.to_string()) })
    })
}

/// Go `chatgptTokenSource`: resolves the access token for every request.
///
/// `interactive_login` is Go's `globalOptions.DeferChatGPTAuth()`: deferring
/// the construction probe marks the TUI `/login` flow as the interactive
/// path. `allow_stored` comes from the pending wiring's trust computation
/// (`catalog::is_chatgpt_login_endpoint` on the resolved base URL and the
/// token-key rules in client.go:84-86).
pub fn chatgpt_token_source(
    env: Arc<dyn environment::Provider>,
    token_key: &str,
    interactive_login: bool,
    allow_stored: bool,
) -> TokenSource {
    chatgpt_token_source_with_stored(
        env,
        token_key,
        interactive_login,
        allow_stored,
        default_stored_token_source(),
    )
}

/// Go `chatgptTokenSource` with an injectable stored-login fallback: the
/// seam Go's tests get from `chatgpt.SetCredentialsPathForTests`.
pub(crate) fn chatgpt_token_source_with_stored(
    env: Arc<dyn environment::Provider>,
    token_key: &str,
    interactive_login: bool,
    allow_stored: bool,
    stored: StoredTokenSource,
) -> TokenSource {
    // Go `cmp.Or(tokenKey, chatgpt.TokenEnvVar)`.
    let token_key = if token_key.is_empty() {
        TOKEN_ENV_VAR.to_string()
    } else {
        token_key.to_string()
    };
    Arc::new(move |ctx: &Context| {
        let (env, stored, ctx) = (env.clone(), stored.clone(), ctx.clone());
        let token_key = token_key.clone();
        Box::pin(async move {
            // Go strips the ChatGPT login from ctx when `!allowStored`
            // (deviation 1); skipping the stored fallback below is the
            // equivalent here.
            if let Some(token) = env.get(&token_key).await {
                if !token.trim().is_empty() {
                    return Ok(token);
                }
            }
            if !allow_stored {
                return Err(format!(
                    "chatgpt provider: set {token_key} explicitly for this configuration"
                ));
            }
            match stored(&ctx).await {
                Ok(token) => Ok(token),
                Err(e) if interactive_login => Err(format!(
                    "chatgpt provider: {e}; use /login in the TUI, run `docker agent setup`, or set {token_key}"
                )),
                Err(e) => Err(format!(
                    "chatgpt provider: {e}; sign in with `docker agent setup` or set {token_key}"
                )),
            }
        })
    })
}

/// Go `chatgptHeaderInjector`: resolves a fresh ChatGPT OAuth token and
/// applies the Codex backend auth headers. Shared by the HTTP middleware and
/// the WebSocket handshake so both transports authenticate identically.
pub struct ChatGPTHeaderInjector {
    token_source: TokenSource,
    session_id: String,
    /// The account id lives in the JWT and only changes when the token does,
    /// so memoize the parse instead of decoding on every request.
    memo: Mutex<AccountIdMemo>,
}

#[derive(Default)]
struct AccountIdMemo {
    last_token: String,
    last_account_id: String,
}

impl ChatGPTHeaderInjector {
    /// Go `newChatGPTHeaderInjector`: a per-client session id (Go
    /// `uuid.NewV4().String()`).
    pub fn new(token_source: TokenSource) -> Self {
        Self {
            token_source,
            session_id: Uuid::new_v4().to_string(),
            memo: Mutex::new(AccountIdMemo::default()),
        }
    }

    /// Resolves a fresh token (Go `apply`, first step).
    async fn resolve(&self, ctx: &Context) -> Result<String, String> {
        (self.token_source)(ctx).await
    }

    /// Go `accountID`.
    pub fn account_id(&self, token: &str) -> String {
        let mut memo = self.memo.lock().unwrap_or_else(|e| e.into_inner());
        if token != memo.last_token {
            memo.last_token = token.to_string();
            memo.last_account_id = parse_claims(token).account_id;
        }
        memo.last_account_id.clone()
    }

    /// Go `apply`, over the WebSocket header-list shape (`ws::HeaderFn`).
    /// The HTTP transport carries a `HeaderMap` and mirrors these rules in
    /// [`ChatGPTAuthMiddleware`].
    pub async fn apply(
        &self,
        ctx: &Context,
        headers: &mut Vec<(String, String)>,
        beta_header: &str,
    ) -> Result<(), String> {
        let token = self.resolve(ctx).await?;
        header_set(headers, "Authorization", &format!("Bearer {token}"));
        let id = self.account_id(&token);
        if !id.is_empty() && header_get(headers, "chatgpt-account-id").unwrap_or("").is_empty() {
            header_set(headers, "chatgpt-account-id", &id);
        }
        if !beta_header.is_empty() && header_get(headers, "OpenAI-Beta").unwrap_or("").is_empty() {
            header_set(headers, "OpenAI-Beta", beta_header);
        }
        if header_get(headers, "originator").unwrap_or("").is_empty() {
            header_set(headers, "originator", ORIGINATOR);
        }
        if header_get(headers, "session_id").unwrap_or("").is_empty() {
            header_set(headers, "session_id", &self.session_id);
        }
        Ok(())
    }
}

/// Case-insensitive `http.Header.Get`.
fn header_get<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Case-insensitive `http.Header.Set`: replaces every existing value.
fn header_set(headers: &mut Vec<(String, String)>, name: &str, value: &str) {
    headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
    headers.push((name.to_string(), value.to_string()));
}

/// Go `chatgptAuthMiddleware`: injects the Codex backend auth headers on
/// every request, re-resolving the token so a long session survives
/// access-token expiry. Headers already set by the user
/// (provider_opts.http_headers) win, except Authorization, which must always
/// carry a fresh token.
pub struct ChatGPTAuthMiddleware {
    injector: Arc<ChatGPTHeaderInjector>,
}

/// Go `chatgptAuthMiddleware(auth)`, installed with
/// `HttpClient::with_middleware` (the pending `Client::new` wiring).
pub fn chatgpt_auth_middleware(injector: Arc<ChatGPTHeaderInjector>) -> ChatGPTAuthMiddleware {
    ChatGPTAuthMiddleware { injector }
}

#[async_trait]
impl Middleware for ChatGPTAuthMiddleware {
    async fn handle(
        &self,
        ctx: &Context,
        mut req: reqwest::Request,
        next: Next<'_>,
    ) -> HttpResult {
        // Go runs one `apply` over `http.Header` for both transports; the
        // HTTP side carries a `HeaderMap`, so the same rules run here in
        // this shape (the list form lives in `ChatGPTHeaderInjector::apply`).
        let token = self
            .injector
            .resolve(ctx)
            .await
            .map_err(HttpError::Other)?;
        let headers = req.headers_mut();
        headers.insert(
            http::header::AUTHORIZATION,
            http::HeaderValue::from_str(&format!("Bearer {token}"))
                .map_err(|e| HttpError::Other(e.to_string()))?,
        );
        let id = self.injector.account_id(&token);
        set_header_if_unset(headers, "chatgpt-account-id", &id);
        set_header_if_unset(headers, "OpenAI-Beta", CHATGPT_BETA_HEADER);
        set_header_if_unset(headers, "originator", ORIGINATOR);
        set_header_if_unset(headers, "session_id", &self.injector.session_id);
        next.run(ctx, req).await
    }
}

/// Sets `name` unless it already carries a value — Go's
/// `header.Get(name) == ""` guard, in `HeaderMap` form.
fn set_header_if_unset(headers: &mut http::HeaderMap, name: &str, value: &str) {
    if value.is_empty() {
        return;
    }
    let (Ok(name), Ok(value)) = (
        http::HeaderName::from_bytes(name.as_bytes()),
        http::HeaderValue::from_str(value),
    ) else {
        return;
    };
    if headers.get(&name).map(|v| v.is_empty()).unwrap_or(true) {
        headers.insert(name, value);
    }
}

/// Go `applyChatGPTResponsesPolicy`: adapts a Responses API request to the
/// ChatGPT Codex backend, which is stricter than the platform API:
///   - store must be false (the backend is stateless for third-party
///     clients);
///   - instructions are required, so system messages move into that field;
///   - client-side sampling and output caps (temperature, top_p,
///     max_output_tokens) are rejected for the served models and are dropped;
///   - reasoning summaries must use the "auto" granularity.
pub fn apply_chatgpt_responses_policy(body: &mut Map<String, Value>) {
    body.insert("store".into(), json!(false));

    let extracted = extract_system_instructions(body);
    let instructions = if extracted.is_empty() {
        CHATGPT_DEFAULT_INSTRUCTIONS
    } else {
        &extracted
    };
    body.insert("instructions".into(), json!(instructions));

    let (temperature, top_p, max_output_tokens) = (
        body.contains_key("temperature"),
        body.contains_key("top_p"),
        body.contains_key("max_output_tokens"),
    );
    if temperature || top_p || max_output_tokens {
        tracing::debug!(
            temperature,
            top_p,
            max_output_tokens,
            "Dropping sampling parameters not supported by the ChatGPT backend"
        );
        body.remove("temperature");
        body.remove("top_p");
        body.remove("max_output_tokens");
    }

    if let Some(Value::Object(reasoning)) = body.get_mut("reasoning") {
        let summary = reasoning
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !summary.is_empty() {
            reasoning.insert("summary".into(), json!("auto"));
        }
    }
}

/// Go `extractSystemInstructions`: removes every system message from the
/// request input and returns their concatenated text. docker-agent emits one
/// system message per source (agent instruction plus each toolset's
/// instructions); the Codex backend expects all of them in the top-level
/// instructions field.
pub fn extract_system_instructions(body: &mut Map<String, Value>) -> String {
    let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return String::new();
    };
    let mut instructions: Vec<String> = Vec::new();
    let mut kept = Vec::with_capacity(input.len());
    for item in std::mem::take(input) {
        if item.get("role").and_then(Value::as_str) == Some("system") {
            if let Some(parts) = item.get("content").and_then(Value::as_array) {
                for part in parts {
                    if part.get("type").and_then(Value::as_str) != Some("input_text") {
                        continue;
                    }
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        if !text.trim().is_empty() {
                            instructions.push(text.to_string());
                        }
                    }
                }
            }
            continue;
        }
        kept.push(item);
    }
    *input = kept;
    instructions.join("\n\n")
}