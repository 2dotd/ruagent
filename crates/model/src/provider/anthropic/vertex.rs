//! Port of `pkg/model/provider/anthropic/vertex/vertex.go`: an Anthropic
//! client for Claude models hosted on Google Cloud's Vertex AI. It lives in
//! its own module so importing the core anthropic provider does not pull the
//! Google Cloud auth stack.
//!
//! The Anthropic-native Vertex AI endpoints (`:rawPredict` /
//! `:streamRawPredict`) are required because Anthropic models on Vertex AI do
//! not support the OpenAI-compatible `/chat/completions` endpoint and fail
//! with `FAILED_PRECONDITION: The deployed model does not support
//! ChatCompletions.` See
//! https://docs.anthropic.com/en/api/claude-on-vertex-ai
//!
//! Deviation: there is no Google ADC / `golang.org/x/oauth2` in this build, so
//! authentication comes from an injected [`TokenSource`] (the openai pattern);
//! [`new_client`] — Go's ADC path — validates first, then returns a typed
//! error. The SDK-side URL/body rewriting and `anthropic_version` injection
//! live in the Anthropic SDK's `vertex` package in Go; they are ported here as
//! middlewares on the client's HTTP stack.

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::{Context, Error, Result};
use serde_json::{json, Value};

use crate::config::{environment, ModelConfig};
use crate::httpclient::{HttpClient, HttpError, HttpResult, Middleware, Next};
use crate::provider::options::{self, ModelOptions, Opt, TokenSource};
use crate::provider::providerutil;

use super::client::Client;

/// Go SDK `vertex.DefaultVersion`: the `anthropic_version` body field Vertex
/// expects on Messages requests.
pub const VERTEX_ANTHROPIC_VERSION: &str = "vertex-2023-10-16";

/// Go `cloudPlatformScope`: the OAuth2 scope required for Vertex AI API
/// access. Only meaningful for the Google ADC path, which this build does not
/// port; kept so a future ADC integration uses the same scope.
#[allow(dead_code)]
pub const CLOUD_PLATFORM_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";

/// Go `NewClient`: creates a new Anthropic client that talks to Claude models
/// hosted on Vertex AI, authenticated with Google Application Default
/// Credentials.
///
/// Deviation: this build has no Google ADC, so once validation passes the
/// call fails with a typed error pointing at [`new_client_with_token_source`].
pub async fn new_client(
    ctx: &Context,
    cfg: Option<ModelConfig>,
    env: Option<Arc<dyn environment::Provider>>,
    project: &str,
    location: &str,
    opts: Vec<Opt>,
) -> Result<Client> {
    build_client(ctx, cfg, env, project, location, None, opts).await
}

/// Go `NewClientWithTokenSource`: [`new_client`] authenticated with `source`
/// instead of Application Default Credentials, which are never looked up. The
/// token is resolved with each request's context, so per-request values such
/// as the session ID reach the source.
pub async fn new_client_with_token_source(
    ctx: &Context,
    cfg: Option<ModelConfig>,
    env: Option<Arc<dyn environment::Provider>>,
    project: &str,
    location: &str,
    source: Option<TokenSource>,
    opts: Vec<Opt>,
) -> Result<Client> {
    // Go checks the source before anything else.
    let Some(source) = source else {
        return Err(Error::Provider("token source is required".into()));
    };
    build_client(ctx, cfg, env, project, location, Some(source), opts).await
}

/// Go `newClient` + the `anthropic.NewClientFromFactoryWithOptions` pipeline:
/// vertex validation first, then the shared factory validation, then the
/// factory (credential probe + client assembly).
async fn build_client(
    ctx: &Context,
    cfg: Option<ModelConfig>,
    env: Option<Arc<dyn environment::Provider>>,
    project: &str,
    location: &str,
    source: Option<TokenSource>,
    opts: Vec<Opt>,
) -> Result<Client> {
    let Some(cfg) = cfg else {
        return Err(Error::Provider("model configuration is required".into()));
    };
    for name in ["native_compaction", "cache_diagnostics"] {
        if providerutil::get_provider_opt_bool(&cfg.provider_opts, name).unwrap_or(false) {
            return Err(Error::Provider(format!(
                "{name} requires the Claude API and is not available on Vertex AI"
            )));
        }
    }
    if providerutil::has_provider_opt(&cfg.provider_opts, "fallbacks") {
        return Err(Error::Provider(
            "fallbacks requires the Claude API and is not available on Vertex AI".into(),
        ));
    }
    let Some(env) = env else {
        return Err(Error::Provider("environment provider is required".into()));
    };
    if project.is_empty() {
        return Err(Error::Provider("vertex AI requires a GCP project".into()));
    }
    if location.is_empty() {
        return Err(Error::Provider("vertex AI requires a GCP location".into()));
    }

    // Config validation (thinking_display, ...) runs before the factory, so
    // configuration errors surface without requiring GCP credentials.
    Client::validate_for_factory(&cfg)?;
    let global = options::apply(&opts);

    // Go `credentials`: the source is probed once so a broken one fails
    // construction, like missing ADC does.
    let Some(source) = source else {
        // Go resolves Application Default Credentials here
        // (`google.FindDefaultCredentials`); this build has no Google auth
        // stack (documented deviation).
        return Err(Error::Provider(
            "vertex AI requires Google Application Default Credentials, which are not available in this build; construct the client with a token source".into(),
        ));
    };
    source(ctx)
        .await
        .map_err(|e| Error::Provider(format!("resolving access token: {e}")))?;

    tracing::debug!(
        project,
        location,
        model = %cfg.model,
        "Creating Anthropic client for Vertex AI"
    );
    let http = vertex_http(&global, &source, project, location);
    let endpoint = vertex_base_url(location);
    tracing::debug!(model = %cfg.model, "Anthropic (Vertex AI) client created successfully");
    Ok(Client::from_factory(cfg, env, global, http, endpoint))
}

/// Go SDK `vertex.WithCredentials`: the regional Vertex AI base URL, with the
/// multi-region aliases.
fn vertex_base_url(location: &str) -> String {
    match location {
        "global" => "https://aiplatform.googleapis.com".to_owned(),
        "us" => "https://aiplatform.us.rep.googleapis.com".to_owned(),
        "eu" => "https://aiplatform.eu.rep.googleapis.com".to_owned(),
        _ => format!("https://{location}-aiplatform.googleapis.com"),
    }
}

/// Go `wrappedHTTPClient` + `tokenSourceOptions` + the SDK registration order.
///
/// The flat Rust middleware chain has no separate SDK/client layers, so the
/// order mirrors what each layer observes in Go: the URL/body rewrite runs
/// first (Anthropic-shaped requests), the bearer middleware authenticates the
/// rewritten request, and the caller's transport wrapper runs innermost —
/// closest to the wire — so it observes the final request, like Go's
/// `client.Transport` wrapper. ([`ModelOptions::wrap_transport`] prepends
/// instead, which would observe the request before the rewrite.)
fn vertex_http(
    global: &ModelOptions,
    source: &TokenSource,
    project: &str,
    location: &str,
) -> HttpClient {
    let mut http = HttpClient::new()
        .with_middleware(Arc::new(VertexRewrite {
            project: project.to_owned(),
            location: location.to_owned(),
        }))
        .with_middleware(Arc::new(VertexBearer {
            source: source.clone(),
        }));
    if let Some(w) = global.transport_wrapper() {
        http = http.with_middleware(w.clone());
    }
    http
}

/// Go SDK `vertex.vertexMiddleware`: rewrites `/v1/messages` requests to the
/// Anthropic-native Vertex AI endpoints and injects the
/// `anthropic_version: vertex-2023-10-16` body field.
struct VertexRewrite {
    project: String,
    location: String,
}

#[async_trait]
impl Middleware for VertexRewrite {
    async fn handle(
        &self,
        ctx: &Context,
        mut req: reqwest::Request,
        next: Next<'_>,
    ) -> HttpResult {
        let path = req.url().path().to_owned();
        if path.contains("/v1/user_profiles") {
            return Err(HttpError::Other(
                "vertex: Vertex AI does not serve the User Profiles API; manage user profiles with a first-party client".into(),
            ));
        }

        if let Some(raw) = req.body().and_then(|b| b.as_bytes()) {
            // Go gates on `gjson.ValidBytes`: raw (non-JSON) bodies must reach
            // the wire byte-for-byte; only a JSON body carries fields to
            // inject or strip.
            if let Ok(mut value) = serde_json::from_slice::<Value>(raw) {
                if let Some(obj) = value.as_object_mut() {
                    if !obj.contains_key("anthropic_version") {
                        obj.insert(
                            "anthropic_version".into(),
                            json!(VERTEX_ANTHROPIC_VERSION),
                        );
                    }
                    if path == "/v1/messages" && req.method() == http::Method::POST {
                        if self.project.is_empty() {
                            return Err(HttpError::Other(
                                "no projectId was given and it could not be resolved from credentials".into(),
                            ));
                        }
                        let model = obj
                            .get("model")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let stream = obj
                            .get("stream")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        obj.remove("model");
                        let specifier = if stream { "streamRawPredict" } else { "rawPredict" };
                        req.url_mut().set_path(&format!(
                            "/v1/projects/{}/locations/{}/publishers/anthropic/models/{model}:{specifier}",
                            self.project, self.location
                        ));
                    } else if path == "/v1/messages/count_tokens" && req.method() == http::Method::POST {
                        if self.project.is_empty() {
                            return Err(HttpError::Other(
                                "no projectId was given and it could not be resolved from credentials".into(),
                            ));
                        }
                        req.url_mut().set_path(&format!(
                            "/v1/projects/{}/locations/{}/publishers/anthropic/models/count-tokens:rawPredict",
                            self.project, self.location
                        ));
                    }
                }
                let rewritten = serde_json::to_vec(&value)
                    .map_err(|e| HttpError::Other(format!("encode JSON body: {e}")))?;
                *req.body_mut() = Some(reqwest::Body::from(rewritten));
            }
        }

        next.run(ctx, req).await
    }
}

/// Go `bearerTokenMiddleware` + the SDK's `option.WithAPIKey("")`: the bearer
/// token is resolved on every request from the request context, and the
/// stray `x-api-key` header the direct Anthropic client sets is removed so a
/// direct-API credential can never leak into Google's infrastructure.
struct VertexBearer {
    source: TokenSource,
}

#[async_trait]
impl Middleware for VertexBearer {
    async fn handle(
        &self,
        ctx: &Context,
        mut req: reqwest::Request,
        next: Next<'_>,
    ) -> HttpResult {
        let token = (self.source)(ctx).await.map_err(HttpError::Other)?;
        req.headers_mut().remove("x-api-key");
        let value = format!("Bearer {token}")
            .parse()
            .map_err(|e: http::header::InvalidHeaderValue| HttpError::Other(e.to_string()))?;
        req.headers_mut().insert(http::header::AUTHORIZATION, value);
        next.run(ctx, req).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::environment::MapEnvProvider;
    use crate::config::ModelConfigExt;
    use crate::httpclient::{context_with_session_id, session_id_from_context};
    use crate::provider::options::{with_http_transport_wrapper, with_max_tokens};
    use futures::StreamExt;
    use ruagent_core::chat::{CompactionResult, Message, MessageRole};
    use ruagent_core::provider::{MessageStream, Provider};
    use std::sync::Mutex;

    /// The canned reply the recording wrapper answers with, as in Go's
    /// `recordingWrapper`: an empty message stream.
    const MESSAGE_STOP_SSE: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

    /// Go `environment.NewMapEnvProvider`.
    fn env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
        Arc::new(MapEnvProvider::new(
            pairs.iter().map(|&(k, v)| (k, v)),
        ))
    }

    fn cfg(model: &str) -> ModelConfig {
        ModelConfig::new("anthropic", model)
    }

    fn always_token() -> TokenSource {
        Arc::new(|_| Box::pin(async { Ok("token".to_string()) }))
    }

    /// Go `recordingWrapper`: records the requests reaching the wire and
    /// answers each with an empty message stream. The endpoint host is a real
    /// Google domain, so the wrapper never calls `next` — tests stay off the
    /// network.
    struct RecordingWrapper(Arc<Mutex<Vec<reqwest::Request>>>);

    #[async_trait]
    impl Middleware for RecordingWrapper {
        async fn handle(
            &self,
            _ctx: &Context,
            req: reqwest::Request,
            _next: Next<'_>,
        ) -> HttpResult {
            self.0.lock().unwrap().push(req);
            Ok(sse_response())
        }
    }

    fn sse_response() -> reqwest::Response {
        let rebuilt = http::Response::builder()
            .status(200)
            .header(http::header::CONTENT_TYPE, "text/event-stream")
            .body(MESSAGE_STOP_SSE.as_bytes().to_vec())
            .unwrap();
        reqwest::Response::from(rebuilt)
    }

    /// Go `drain`: consumes the stream, ignoring errors — the canned reply
    /// carries no `message_start`, exactly like the Go test server's.
    async fn drain(stream: MessageStream) {
        let mut stream = stream;
        while let Some(r) = stream.next().await {
            let _ = r;
        }
    }

    // With an explicit token source, no ADC lookup happens: the token is
    // resolved on every request, from the request context, and reaches the
    // Vertex endpoint through our own transport without the SDK's OAuth
    // wrapper overriding it.
    #[tokio::test]
    async fn test_new_client_with_token_source() {
        let got: Arc<Mutex<Vec<reqwest::Request>>> = Arc::new(Mutex::new(Vec::new()));
        let sessions: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let source: TokenSource = {
            let sessions = sessions.clone();
            Arc::new(move |ctx: &Context| {
                // The session ID is read while the request context is alive;
                // the boxed future itself is 'static.
                let session = session_id_from_context(ctx).to_owned();
                let sessions = sessions.clone();
                Box::pin(async move {
                    let mut seen = sessions.lock().unwrap();
                    seen.push(session);
                    Ok(format!("token-{}", seen.len()))
                })
            })
        };
        let client = new_client_with_token_source(
            &Context::background(),
            Some(cfg("claude-sonnet-4-6")),
            Some(env(&[("ANTHROPIC_API_KEY", "must-not-leak")])),
            "test-project",
            "us-east5",
            Some(source),
            vec![with_http_transport_wrapper(Arc::new(RecordingWrapper(
                got.clone(),
            )))],
        )
        .await
        .unwrap();
        assert_eq!(
            *sessions.lock().unwrap(),
            vec!["".to_owned()],
            "the token is checked once at construction"
        );

        for session in ["session-a", "session-b"] {
            let ctx = context_with_session_id(&Context::background(), session);
            let stream = client
                .create_chat_completion_stream(
                    &ctx,
                    &[Message::new(MessageRole::User, "hello")],
                    &[],
                )
                .await
                .unwrap();
            drain(stream).await;
        }

        assert_eq!(
            *sessions.lock().unwrap(),
            vec![
                "".to_owned(),
                "session-a".to_owned(),
                "session-b".to_owned()
            ]
        );
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 2);
        for (i, req) in got.iter().enumerate() {
            assert_eq!(
                req.url().host_str(),
                Some("us-east5-aiplatform.googleapis.com")
            );
            assert_eq!(
                req.url().path(),
                "/v1/projects/test-project/locations/us-east5/publishers/anthropic/models/claude-sonnet-4-6:streamRawPredict"
            );
            assert_eq!(
                req.headers()
                    .get("authorization")
                    .and_then(|v| v.to_str().ok()),
                Some(format!("Bearer token-{}", i + 2).as_str())
            );
            assert!(
                req.headers().get("x-api-key").is_none(),
                "the stray X-Api-Key header must not leak into Google's infrastructure"
            );
        }
    }

    // A cancelled request context fails the request before anything is sent.
    //
    // Deviation: Go additionally asserts the source *saw* the cancelled
    // context (and returned `ctx.Err()`); Rust's `HttpClient::send`
    // short-circuits an already-cancelled context through its biased select
    // before the middleware chain runs, so the per-request source call never
    // happens. Cancellation still fails the request pre-wire, and the
    // per-request-context contract is covered by the session IDs above.
    #[tokio::test]
    async fn test_new_client_with_token_source_request_context() {
        let got: Arc<Mutex<Vec<reqwest::Request>>> = Arc::new(Mutex::new(Vec::new()));
        let sessions: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let source: TokenSource = {
            let sessions = sessions.clone();
            Arc::new(move |ctx: &Context| {
                let session = session_id_from_context(ctx).to_owned();
                let sessions = sessions.clone();
                Box::pin(async move {
                    sessions.lock().unwrap().push(session);
                    Ok("token".to_string())
                })
            })
        };
        let client = new_client_with_token_source(
            &Context::background(),
            Some(cfg("claude-sonnet-4-6")),
            Some(env(&[])),
            "test-project",
            "us-east5",
            Some(source),
            vec![with_http_transport_wrapper(Arc::new(RecordingWrapper(
                got.clone(),
            )))],
        )
        .await
        .unwrap();

        let ctx = Context::background();
        ctx.cancel.cancel();
        // `MessageStream` is not Debug, so `unwrap_err` is unavailable.
        let Err(err) = client
            .create_chat_completion_stream(
                &ctx,
                &[Message::new(MessageRole::User, "hello")],
                &[],
            )
            .await
        else {
            panic!("a cancelled context must fail the request, not return a stream");
        };

        assert!(
            matches!(err, Error::Cancelled),
            "a cancelled context fails the request: {err}"
        );
        assert!(
            got.lock().unwrap().is_empty(),
            "nothing may reach the wire after cancellation"
        );
        assert_eq!(
            *sessions.lock().unwrap(),
            vec!["".to_owned()],
            "only the construction probe runs; the cancelled request is \
             short-circuited before the middleware chain (documented deviation)"
        );
    }

    // Options are applied exactly once even though the token-source path needs
    // them inside the SDK client factory.
    #[tokio::test]
    async fn test_new_client_with_token_source_applies_options_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let applied = Arc::new(AtomicUsize::new(0));
        let counter = applied.clone();
        let count_opt: Opt = Some(Arc::new(move |_: &mut ModelOptions| {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        let client = new_client_with_token_source(
            &Context::background(),
            Some(cfg("claude-sonnet-4-6")),
            Some(env(&[])),
            "test-project",
            "us-east5",
            Some(always_token()),
            vec![count_opt, with_max_tokens(42)],
        )
        .await
        .unwrap();
        assert_eq!(applied.load(Ordering::SeqCst), 1);
        assert_eq!(client.cfg.model_options.max_tokens(), 42);
    }

    #[tokio::test]
    async fn test_new_client_with_token_source_fails_fast() {
        let ctx = Context::background();
        let err = new_client_with_token_source(
            &ctx,
            Some(cfg("claude-sonnet-4-6")),
            Some(env(&[])),
            "test-project",
            "us-east5",
            None,
            vec![],
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("token source is required"));

        let failing: TokenSource = Arc::new(|_| Box::pin(async { Err("no token".to_string()) }));
        let err = new_client_with_token_source(
            &ctx,
            Some(cfg("claude-sonnet-4-6")),
            Some(env(&[])),
            "test-project",
            "us-east5",
            Some(failing),
            vec![],
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("resolving access token: no token"));
    }

    #[tokio::test]
    async fn test_new_client_rejects_full_thinking_display_on_unsupported_model() {
        let mut c = cfg("claude-sonnet-5");
        c.opts_mut()
            .insert("thinking_display".to_owned(), json!("display"));
        // Validation runs before GCP credential discovery, so no credentials needed.
        let err = new_client(
            &Context::background(),
            Some(c),
            Some(env(&[])),
            "project",
            "location",
            vec![],
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("does not support thinking_display"));
    }

    #[tokio::test]
    async fn test_new_client_requires_project_and_location() {
        let ctx = Context::background();
        let err = new_client(&ctx, Some(cfg("claude-sonnet-4-6")), Some(env(&[])), "", "location", vec![])
            .await
            .unwrap_err();
        assert!(err.to_string().contains("requires a GCP project"));

        let err = new_client(&ctx, Some(cfg("claude-sonnet-4-6")), Some(env(&[])), "project", "", vec![])
            .await
            .unwrap_err();
        assert!(err.to_string().contains("requires a GCP location"));
    }

    #[tokio::test]
    async fn test_new_client_requires_config_and_env() {
        let ctx = Context::background();
        let err = new_client(&ctx, None, Some(env(&[])), "project", "location", vec![])
            .await
            .unwrap_err();
        assert!(err.to_string().contains("model configuration is required"));

        let err = new_client(&ctx, Some(cfg("claude-sonnet-4-6")), None, "project", "location", vec![])
            .await
            .unwrap_err();
        assert!(err.to_string().contains("environment provider is required"));
    }

    #[tokio::test]
    async fn test_reject_claude_api_only_features() {
        for feature in ["native_compaction", "cache_diagnostics"] {
            let mut c = cfg("claude-opus-5");
            c.opts_mut().insert(feature.to_owned(), json!(true));
            let err = new_client(
                &Context::background(),
                Some(c),
                Some(env(&[])),
                "project",
                "location",
                vec![],
            )
            .await
            .unwrap_err();
            assert!(
                err.to_string().contains("requires the Claude API"),
                "{feature}: {err}"
            );
        }
    }

    #[tokio::test]
    async fn test_new_client_rejects_fallbacks() {
        for fallbacks in [json!("default"), json!(["claude-sonnet-4-6"])] {
            let mut c = cfg("claude-opus-4-8");
            c.opts_mut().insert("fallbacks".to_owned(), fallbacks);
            let err = new_client(
                &Context::background(),
                Some(c),
                Some(env(&[])),
                "project",
                "location",
                vec![],
            )
            .await
            .unwrap_err();
            assert!(err.to_string().contains("requires the Claude API"));
        }
    }

    // Vertex cannot enable native compaction, so a block recorded on the Claude
    // API is not replayed; the summary text is sent instead.
    #[tokio::test]
    async fn test_vertex_does_not_replay_compaction_block() {
        let got: Arc<Mutex<Vec<reqwest::Request>>> = Arc::new(Mutex::new(Vec::new()));
        let client = new_client_with_token_source(
            &Context::background(),
            Some(cfg("claude-sonnet-5-5")),
            Some(env(&[])),
            "test-project",
            "us-east5",
            Some(always_token()),
            vec![with_http_transport_wrapper(Arc::new(RecordingWrapper(
                got.clone(),
            )))],
        )
        .await
        .unwrap();

        let mut summary = Message::new(MessageRole::User, "Summary.");
        summary.compaction = Some(CompactionResult {
            provider: "anthropic".to_owned(),
            summary: "Summary.".to_owned(),
            block: Some(json!({"type": "compaction", "content": "Summary.", "signature": "sig-c"})),
            ..Default::default()
        });
        let messages = [summary, Message::new(MessageRole::User, "u3")];
        let stream = client
            .create_chat_completion_stream(&Context::background(), &messages, &[])
            .await
            .unwrap();
        drain(stream).await;

        let got = got.lock().unwrap();
        assert_eq!(got.len(), 1);
        let req = &got[0];
        let betas = req
            .headers()
            .get("anthropic-beta")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            !betas.contains("compact-2026-09-04"),
            "the compaction beta must not be sent: {betas}"
        );
        let body = String::from_utf8(
            req.body()
                .and_then(|b| b.as_bytes())
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            !body.contains("\"type\":\"compaction\""),
            "the recorded compaction block must not be replayed: {body}"
        );
        assert!(
            body.contains("Summary."),
            "the summary text is sent instead: {body}"
        );
    }
}