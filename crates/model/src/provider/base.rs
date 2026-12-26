//! Port of `pkg/model/provider/base/opencode.go`: the OpenCode session
//! header. OpenCode asks clients to send a stable per-conversation ID for
//! routing and prompt caching; the ID is derived as a UUIDv5 (SHA-1) of the
//! context session id under a fixed namespace so it is stable across
//! processes and opaque on the wire.
//!
//! Go wraps `http.Client.Transport`; RU's seam is the httpclient middleware
//! chain. `WrapOpenCodeSession` is installed *after* (i.e. outside) the user
//! transport wrapper — `options::wrap_transport` inserts the wrapper at the
//! head of the chain, so the opencode middleware goes in with
//! `with_outer_middleware` and the wrapper sees the header on every request.

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::Context;

use crate::config::ModelConfig;
use crate::httpclient::{
    session_id_from_context, HttpClient, HttpError, HttpResult, Middleware, Next,
};

/// Go `OpenCodeSessionHeader`: carries the stable per-conversation ID
/// OpenCode asks clients to send for routing and prompt caching.
pub const OPENCODE_SESSION_HEADER: &str = "x-opencode-session";

const OPENCODE_HOST: &str = "opencode.ai";
const OPENCODE_HOST_SUFFIX: &str = ".opencode.ai";

/// Salts the hash so the header cannot be mapped back to the session ID
/// (Go `opencodeSessionNamespace`).
const SESSION_NAMESPACE: &str = "6f0c2a1e-8d4b-4c7f-9a3e-2b5d7e9f1c03";

/// Go `IsOpenCodeProvider`: reports whether cfg's base URL points at
/// opencode.ai or a subdomain of it. The provider name alone never counts —
/// aliases can be pointed at any host, and custom providers can land on
/// opencode.ai.
pub fn is_opencode_provider(cfg: &ModelConfig) -> bool {
    let Ok(url) = reqwest::Url::parse(&cfg.base_url) else {
        // Empty, invalid, or scheme-less base URL.
        return false;
    };
    // `Url` lowercases the host and excludes the port and userinfo
    // (Go: `strings.ToLower(u.Hostname())`).
    let Some(host) = url.host_str() else {
        return false;
    };
    host == OPENCODE_HOST || host.ends_with(OPENCODE_HOST_SUFFIX)
}

/// Go `opencodeSessionID`: UUIDv5 (SHA-1, RFC 4122) of the session id under
/// the OpenCode namespace — one ID per conversation, stable across
/// processes. Go `googleuuid.NewSHA1(namespace, id)` is exactly RFC 4122
/// UUIDv5, which is `uuid::Uuid::new_v5` (the `v5` feature).
pub(crate) fn opencode_session_id(session_id: &str) -> String {
    let ns =
        uuid::Uuid::parse_str(SESSION_NAMESPACE).expect("pinned namespace must parse");
    uuid::Uuid::new_v5(&ns, session_id.as_bytes()).to_string()
}

/// Go `opencodeSessionTransport`: sets the header per request unless already
/// set (case-insensitive, Go's `Header.Get`), from the session on the
/// context (UUIDv5) or the per-client fallback (UUIDv4, fixed at client
/// construction). Go clones the caller's request before setting the header;
/// RU's `HttpClient::send` clones per attempt and the middleware mutates
/// only its own clone, so the caller's request is never modified
/// structurally.
pub(crate) struct OpenCodeSessionMiddleware {
    fallback: String,
}

impl OpenCodeSessionMiddleware {
    pub(crate) fn new() -> Self {
        Self {
            fallback: uuid::Uuid::new_v4().to_string(),
        }
    }
}

#[async_trait]
impl Middleware for OpenCodeSessionMiddleware {
    async fn handle(
        &self,
        ctx: &Context,
        mut req: reqwest::Request,
        next: Next<'_>,
    ) -> HttpResult {
        if req.headers().contains_key(OPENCODE_SESSION_HEADER) {
            return next.run(ctx, req).await;
        }
        let id = match session_id_from_context(ctx) {
            "" => self.fallback.clone(),
            sid => opencode_session_id(sid),
        };
        let value = http::HeaderValue::from_str(&id)
            .map_err(|e| HttpError::Other(format!("opencode session id: {e}")))?;
        req.headers_mut()
            .insert(http::header::HeaderName::from_static(OPENCODE_SESSION_HEADER), value);
        next.run(ctx, req).await
    }
}

/// Go `WrapOpenCodeSession`: installs the session-header middleware when cfg
/// targets OpenCode; a no-op for every other provider. Call it after (i.e.
/// outside) the user transport wrapper is installed so the wrapper sees the
/// header — mirrors Go wrapping `client.Transport` after `WrapTransport`.
pub fn wrap_opencode_session(cfg: &ModelConfig, http: HttpClient) -> HttpClient {
    if !is_opencode_provider(cfg) {
        return http;
    }
    http.with_outer_middleware(Arc::new(OpenCodeSessionMiddleware::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ModelConfigExt;
    use crate::httpclient::{context_with_session_id, RetryPolicy};
    use uuid::Uuid;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn cfg_with_base(base_url: &str) -> ModelConfig {
        let mut cfg = ModelConfig::new("custom", "m");
        cfg.base_url = base_url.to_owned();
        cfg
    }

    fn header_of(req: &wiremock::Request) -> Option<String> {
        req.headers
            .get(OPENCODE_SESSION_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    }

    /// Port of `TestIsOpenCodeProvider` (15 rows). The nil-config row has no
    /// Rust counterpart — `is_opencode_provider` takes `&ModelConfig`; the
    /// rows depend only on the base URL, so provider names collapse into the
    /// table.
    #[test]
    fn is_opencode_provider_table() {
        for (base_url, want) in [
            // opencode-go / opencode-zen aliases, base URL already resolved
            ("https://opencode.ai/zen/go/v1", true),
            ("https://opencode.ai/zen/v1", true),
            // alias pointed at another host
            ("https://proxy.example/v1", false),
            // alias name alone is not enough (empty base URL)
            ("", false),
            // custom anthropic/google-style providers on opencode.ai
            ("https://opencode.ai/zen", true),
            // subdomain
            ("https://eu.opencode.ai/zen/v1", true),
            // host case and port are ignored
            ("https://OpenCode.AI:443/zen/v1", true),
            // lookalike host is not opencode
            ("https://notopencode.ai/v1", false),
            // opencode.ai in path only
            ("https://evil.example/opencode.ai/v1", false),
            // built-in providers off opencode (openai/anthropic rows have an
            // empty base URL; github-copilot has its own host)
            ("https://api.openai.com/v1", false),
            ("https://api.githubcopilot.com", false),
            // invalid URL
            ("://bad", false),
        ] {
            assert_eq!(
                is_opencode_provider(&cfg_with_base(base_url)),
                want,
                "base_url {base_url:?}"
            );
        }
    }

    /// Port of `TestOpenCodeSessionIDIsStableAndOpaque`: pinned UUIDv5
    /// vectors (Go test + Python `uuid.uuid5` cross-check), stability and
    /// opacity.
    #[test]
    fn opencode_session_id_is_stable_and_opaque() {
        let a = opencode_session_id("conversation-a");
        let b = opencode_session_id("conversation-b");

        // Pinned: a namespace change would rotate every resumed session's ID.
        assert_eq!(a, "58407f8e-c204-56ce-8fcf-8ae43bcc4a8c");
        assert_eq!(b, "f47f3c5f-564b-560b-b0cb-5b5ec7d992e5");
        assert_ne!(a, b, "different sessions must map to different header values");
        assert_ne!(a, "conversation-a", "raw session ID must not leak");
        let parsed = Uuid::parse_str(&b).expect("header value must be a UUID");
        assert_eq!(parsed.get_version_num(), 5);
    }

    /// Port of `TestWrapOpenCodeSessionOnlyWrapsOpenCodeClients`, adapted:
    /// RU's `HttpClient` does not expose its middleware chain, so the Go
    /// transport-identity assertions become behavioral ones — a non-OpenCode
    /// cfg leaves the client untouched (no header on the wire), an OpenCode
    /// cfg installs the middleware. Go's nil-client panic guard has no
    /// counterpart (`HttpClient` is a value type).
    #[tokio::test]
    async fn wrap_opencode_session_only_wraps_opencode_clients() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
            .mount(&srv)
            .await;

        let ctx = context_with_session_id(&Context::background(), "conversation-a");

        // Other host: the wrap is a no-op — no header on the wire.
        let http = wrap_opencode_session(
            &cfg_with_base("https://api.anthropic.com"),
            HttpClient::new(),
        );
        let req = http
            .inner()
            .post(format!("{}/chat/completions", srv.uri()))
            .body("{}")
            .build()
            .unwrap();
        http.send(&ctx, req, RetryPolicy::none()).await.unwrap();

        // opencode.ai: the middleware is installed — derived header on the
        // wire.
        let http = wrap_opencode_session(&cfg_with_base("https://opencode.ai/zen"), HttpClient::new());
        let req = http
            .inner()
            .post(format!("{}/chat/completions", srv.uri()))
            .body("{}")
            .build()
            .unwrap();
        http.send(&ctx, req, RetryPolicy::none()).await.unwrap();

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 2);
        assert!(
            header_of(&reqs[0]).is_none(),
            "non-OpenCode clients must keep their transport"
        );
        assert_eq!(
            header_of(&reqs[1]).as_deref(),
            Some(opencode_session_id("conversation-a").as_str())
        );
    }

    /// Port of `TestOpenCodeSessionTransportSetsHeaderPerSession`. The
    /// caller-request-immutability assertion is structural in RU (see the
    /// middleware doc comment) and not re-tested.
    #[tokio::test]
    async fn opencode_session_transport_sets_header_per_session() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
            .mount(&srv)
            .await;

        let http =
            HttpClient::new().with_middleware(Arc::new(OpenCodeSessionMiddleware::new()));
        let ctx_a = context_with_session_id(&Context::background(), "conversation-a");
        let ctx_b = context_with_session_id(&Context::background(), "conversation-b");
        let ctx_empty = Context::background();

        for ctx in [&ctx_a, &ctx_a, &ctx_b, &ctx_empty, &ctx_empty] {
            let req = http
                .inner()
                .post(format!("{}/v1/chat", srv.uri()))
                .body("{}")
                .build()
                .unwrap();
            http.send(ctx, req, RetryPolicy::none()).await.unwrap();
        }

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 5);
        let seen: Vec<String> = reqs.iter().map(|r| header_of(r).unwrap_or_default()).collect();
        assert_eq!(seen[0], opencode_session_id("conversation-a"));
        assert_eq!(
            seen[0], seen[1],
            "one conversation must keep one stable ID across requests"
        );
        assert_eq!(seen[2], opencode_session_id("conversation-b"));
        assert!(
            !seen[3].is_empty(),
            "header must still be sent when no session is on the context"
        );
        assert_eq!(seen[3], seen[4], "fallback ID must be stable for the client's lifetime");
        assert_ne!(seen[0], seen[3], "fallback must not collide with a derived ID");
        let fallback = Uuid::parse_str(&seen[3]).expect("fallback must be a UUID");
        assert_eq!(fallback.get_version_num(), 4, "fallback must remain a v4 UUID");
    }

    /// Port of `TestOpenCodeSessionTransportKeepsPinnedHeader`: a header the
    /// caller already set wins.
    #[tokio::test]
    async fn opencode_session_transport_keeps_pinned_header() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
            .mount(&srv)
            .await;

        let http =
            HttpClient::new().with_middleware(Arc::new(OpenCodeSessionMiddleware::new()));
        let ctx = context_with_session_id(&Context::background(), "conversation-a");
        let mut req = http
            .inner()
            .post(format!("{}/v1/responses", srv.uri()))
            .body("{}")
            .build()
            .unwrap();
        req.headers_mut().insert(
            http::header::HeaderName::from_static(OPENCODE_SESSION_HEADER),
            "pinned-by-user".parse::<http::HeaderValue>().unwrap(),
        );
        http.send(&ctx, req, RetryPolicy::none()).await.unwrap();

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(
            header_of(&reqs[0]).as_deref(),
            Some("pinned-by-user"),
            "a user-pinned header must survive"
        );
    }
}