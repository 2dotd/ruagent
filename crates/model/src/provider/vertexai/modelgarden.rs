//! Port of `pkg/model/provider/vertexai/modelgarden.go`: client selection for
//! non-Gemini models on Vertex AI Model Garden.
//!
//! Deviations from Go (full list in docs/port/model.md):
//! - No Google ADC / `golang.org/x/oauth2` in this build: the OpenAI path
//!   without a token source fails with a typed error mirroring
//!   [`crate::provider::anthropic::vertex`]'s no-ADC error.
//! - Go's `deepcopy.Value` errors are N/A — `ModelConfig: Clone` is a deep
//!   copy of owned values.
//! - The transport wrapper observation point differs per publisher because
//!   the inner clients place it differently (see the test module docs).

use std::any::Any;
use std::sync::Arc;

use ruagent_core::{
    chat::Message,
    provider::{
        BatchEmbeddingProvider, EmbeddingProvider, MessageStream, ModelId, Provider,
        RerankingProvider,
    },
    tools::Tool,
    Context, Error, Result,
};
use serde_json::json;

use crate::config::{environment, ModelConfig, ModelConfigExt};
use crate::provider::anthropic;
use crate::provider::contracts::{Config, ModelProvider, RebuildProviderFn};
use crate::provider::options::{self, Opt, TokenSource};

/// Go `Client = contracts.Provider`: both anthropic.Client and openai.Client
/// satisfy it. The Rust equivalent is this enum.
pub enum Client {
    Anthropic(anthropic::Client),
    OpenAi(crate::provider::openai::Client),
}

#[async_trait::async_trait]
impl Provider for Client {
    fn base_config_any(&self) -> Option<&dyn std::any::Any> {
        Some(ModelProvider::base_config(self))
    }
    fn id(&self) -> ModelId {
        match self {
            Client::Anthropic(c) => c.id(),
            Client::OpenAi(c) => c.id(),
        }
    }

    fn as_embedding(&self) -> Option<&dyn EmbeddingProvider> {
        match self {
            Client::Anthropic(c) => c.as_embedding(),
            Client::OpenAi(c) => c.as_embedding(),
        }
    }

    fn as_batch_embedding(&self) -> Option<&dyn BatchEmbeddingProvider> {
        match self {
            Client::Anthropic(c) => c.as_batch_embedding(),
            Client::OpenAi(c) => c.as_batch_embedding(),
        }
    }

    fn as_reranking(&self) -> Option<&dyn RerankingProvider> {
        match self {
            Client::Anthropic(c) => c.as_reranking(),
            Client::OpenAi(c) => c.as_reranking(),
        }
    }

    async fn create_chat_completion_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream> {
        match self {
            Client::Anthropic(c) => c.create_chat_completion_stream(ctx, messages, tools).await,
            Client::OpenAi(c) => c.create_chat_completion_stream(ctx, messages, tools).await,
        }
    }
}

impl ModelProvider for Client {
    fn base_config(&self) -> &Config {
        match self {
            Client::Anthropic(c) => c.base_config(),
            Client::OpenAi(c) => c.base_config(),
        }
    }

    fn set_dispatch_config(&mut self, cfg: ModelConfig) {
        match self {
            Client::Anthropic(c) => c.set_dispatch_config(cfg),
            Client::OpenAi(c) => c.set_dispatch_config(cfg),
        }
    }

    fn set_provider_rebuilder(&mut self, rebuild: RebuildProviderFn) {
        match self {
            Client::Anthropic(c) => c.set_provider_rebuilder(rebuild),
            Client::OpenAi(c) => c.set_provider_rebuilder(rebuild),
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Go `IsModelGardenConfig`: returns true when the config describes a
/// non-Gemini model on Vertex AI (i.e. the "publisher" provider_opt is set
/// to something other than "google").
pub fn is_model_garden_config(cfg: Option<&ModelConfig>) -> bool {
    let p = publisher(cfg);
    !p.is_empty() && !p.eq_ignore_ascii_case("google")
}

/// Go `NewClient`: creates a client for a non-Gemini model on Vertex AI Model
/// Garden, choosing the right endpoint based on the publisher:
///
/// - publisher: anthropic → Anthropic-native `:streamRawPredict` endpoint.
/// - other publishers → Vertex AI's OpenAI-compatible `/chat/completions`.
///
/// The underlying client is constructed with a Provider field rewritten so
/// that downstream capability lookups against models.dev resolve correctly.
/// A stored token-source option replaces ADC and survives reconstruction.
pub async fn new_client(
    ctx: Context,
    cfg: ModelConfig,
    env: Arc<dyn environment::Provider>,
    opts: Vec<Opt>,
) -> Result<Client> {
    let o = options::apply(&opts);
    let opts = options::from_model_options(&o);
    if let Some(source) = o.token_source().cloned() {
        return new_client_with_token_source(ctx, cfg, env, Some(source), opts).await;
    }
    let (project, location) = resolve_project_location(&ctx, Some(&cfg), env.as_ref()).await?;
    let rewritten = with_models_dev_provider(&cfg);
    let client = if publisher(Some(&cfg)).eq_ignore_ascii_case("anthropic") {
        Client::Anthropic(
            anthropic::vertex::new_client(
                &ctx,
                Some(rewritten),
                Some(env.clone()),
                &project,
                &location,
                opts,
            )
            .await?,
        )
    } else {
        Client::OpenAi(new_openai_client(&ctx, rewritten, env, &project, &location, opts).await?)
    };
    Ok(with_dispatch_config(client, cfg))
}

/// Go `NewClientWithTokenSource`: [`new_client`] authenticated with `source`
/// instead of Application Default Credentials, which are never looked up. The
/// token is resolved with each request's context. The explicit source
/// overrides any token-source option and is retained for subsequent clones.
pub async fn new_client_with_token_source(
    ctx: Context,
    cfg: ModelConfig,
    env: Arc<dyn environment::Provider>,
    source: Option<TokenSource>,
    opts: Vec<Opt>,
) -> Result<Client> {
    let Some(source) = source else {
        return Err(Error::Provider("token source is required".into()));
    };
    let (project, location) = resolve_project_location(&ctx, Some(&cfg), env.as_ref()).await?;
    // Go appends the explicit source to the opts so it survives reconstruction.
    let mut opts = opts;
    opts.push(options::with_token_source(source.clone()));
    let rewritten = with_models_dev_provider(&cfg);
    let client = if publisher(Some(&cfg)).eq_ignore_ascii_case("anthropic") {
        Client::Anthropic(
            anthropic::vertex::new_client_with_token_source(
                &ctx,
                Some(rewritten),
                Some(env.clone()),
                &project,
                &location,
                Some(source),
                opts,
            )
            .await?,
        )
    } else {
        Client::OpenAi(
            new_openai_client_with_token_source(
                &ctx,
                rewritten,
                env,
                &project,
                &location,
                source,
                opts,
            )
            .await?,
        )
    };
    Ok(with_dispatch_config(client, cfg))
}

/// Go `withDispatchConfig`: both inner clients implement `SetDispatchConfig`
/// in Rust, so the Go type assertion always succeeds. Rust's owned
/// `ModelConfig` makes the deepcopy-error path N/A.
fn with_dispatch_config(mut client: Client, cfg: ModelConfig) -> Client {
    client.set_dispatch_config(cfg);
    client
}

/// Go `withModelsDevProvider`: returns a copy of cfg with its Provider field
/// rewritten so that `Provider + "/" + Model` becomes a valid models.dev key.
/// The original cfg is never mutated so callers — and the wider runtime —
/// keep their "google" provider view.
fn with_models_dev_provider(cfg: &ModelConfig) -> ModelConfig {
    // Go `deepcopy.Value`; Rust's Clone is deep for owned state.
    let mut out = cfg.clone();
    let p = models_dev_provider(Some(cfg));
    if !p.is_empty() {
        out.provider = p.to_owned();
    }
    out
}

/// Go `modelsDevProvider`: returns the models.dev provider key that hosts the
/// model described by cfg, or "" if the publisher is unset.
///
/// On Vertex AI Model Garden the model-name format depends on the publisher:
///
/// - Anthropic Claude is referenced by a bare model name (no prefix), e.g.
///   `claude-sonnet-4-20250514`. models.dev keys these under the top-level
///   `anthropic` provider.
/// - Other publishers are referenced via Vertex AI's OpenAI-compatible API
///   with a `<publisher>/<model>` prefix, e.g.
///   `meta/llama-4-maverick-17b-128e-instruct-maas`. models.dev keys these
///   under `google-vertex` with the publisher prefix kept in the model name.
///
/// Returning the publisher name unchanged for non-Anthropic models would
/// produce double-prefixed IDs like `meta/meta/llama-4-...` that do not exist
/// in models.dev.
fn models_dev_provider(cfg: Option<&ModelConfig>) -> &'static str {
    crate::modelinfo::vertex_models_dev_provider(publisher(cfg))
}

/// Go `publisher`: returns the provider_opts.publisher string, or "" if
/// unset (or not a string).
fn publisher(cfg: Option<&ModelConfig>) -> &str {
    cfg.and_then(|c| c.opt_str("publisher")).unwrap_or("")
}

/// Go `resolveProjectLocation`: reads project and location from
/// provider_opts, falls back to GOOGLE_CLOUD_PROJECT / GOOGLE_CLOUD_LOCATION,
/// expands env var references, and validates the resulting values.
async fn resolve_project_location(
    _ctx: &Context,
    cfg: Option<&ModelConfig>,
    env: &dyn environment::Provider,
) -> Result<(String, String)> {
    let Some(cfg) = cfg else {
        return Err(Error::Provider("model configuration is required".into()));
    };

    let mut project = cfg.opt_str("project").unwrap_or_default().to_owned();
    let mut location = cfg.opt_str("location").unwrap_or_default().to_owned();

    project = environment::expand(&project, env)
        .await
        .map_err(|e| Error::Provider(format!("expanding project: {e}")))?;
    location = environment::expand(&location, env)
        .await
        .map_err(|e| Error::Provider(format!("expanding location: {e}")))?;

    if project.is_empty() {
        project = env.get("GOOGLE_CLOUD_PROJECT").await.unwrap_or_default();
    }
    if location.is_empty() {
        location = env.get("GOOGLE_CLOUD_LOCATION").await.unwrap_or_default();
    }

    if project.is_empty() {
        return Err(Error::Provider(
            "vertex AI Model Garden requires a GCP project (set provider_opts.project or GOOGLE_CLOUD_PROJECT)".into(),
        ));
    }
    if location.is_empty() {
        return Err(Error::Provider(
            "vertex AI Model Garden requires a GCP location (set provider_opts.location or GOOGLE_CLOUD_LOCATION)".into(),
        ));
    }

    // Validate to prevent URL path manipulation.
    if !valid_gcp_identifier(&project) {
        return Err(Error::Provider(format!("invalid GCP project ID: {project:?}")));
    }
    if !valid_gcp_identifier(&location) {
        return Err(Error::Provider(format!("invalid GCP location: {location:?}")));
    }

    Ok((project, location))
}

/// Go `validGCPIdentifier` (`^[a-z][a-z0-9-]{1,29}$`): GCP project IDs and
/// location names. Implemented with plain byte checks — the crate has no
/// regex dependency.
fn valid_gcp_identifier(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2
        && b.len() <= 30
        && b[0].is_ascii_lowercase()
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// Go `newOpenAIClient`: creates a client pointing at Vertex AI's
/// OpenAI-compatible endpoint. It uses Google Application Default Credentials
/// for authentication.
async fn new_openai_client(
    _ctx: &Context,
    cfg: ModelConfig,
    _env: Arc<dyn environment::Provider>,
    project: &str,
    location: &str,
    _opts: Vec<Opt>,
) -> Result<crate::provider::openai::Client> {
    tracing::debug!(
        publisher = publisher(Some(&cfg)),
        project,
        location,
        model = %cfg.model,
        base_url = openai_base_url(project, location),
        "Creating Vertex AI Model Garden client"
    );
    // Go resolves google.DefaultTokenSource(ctx, cloudPlatformScope) here;
    // this build has no Google auth stack (documented deviation).
    Err(Error::Provider(
        "failed to obtain GCP credentials for Vertex AI: Google Application Default Credentials are not available in this build (run 'gcloud auth application-default login' or construct with a token source)".into(),
    ))
}

/// Go `openAIBaseURL`: Vertex AI's OpenAI-compatible endpoint for a project.
/// https://cloud.google.com/vertex-ai/generative-ai/docs/partner-models/use-partner-models#openai_sdk
fn openai_base_url(project: &str, location: &str) -> String {
    let host = match location {
        "global" => "aiplatform.googleapis.com",
        "us" | "eu" => &format!("aiplatform.{location}.rep.googleapis.com"),
        _ => &format!("{location}-aiplatform.googleapis.com"),
    };
    format!(
        "https://{host}/v1beta1/projects/{}/locations/{}/endpoints/openapi",
        path_escape(project),
        path_escape(location)
    )
}

/// Go `url.PathEscape`, restricted to what the inputs can contain: the GCP
/// identifier validator only allows `[a-z0-9-]`, all unreserved characters,
/// so the escape is the identity for every reachable input. Unreserved
/// characters (A-Za-z0-9-_.~) pass through; everything else is
/// percent-encoded with uppercase hex, matching Go's escaping.
fn path_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Go `newOpenAIClientWithTokenSource`.
async fn new_openai_client_with_token_source(
    ctx: &Context,
    cfg: ModelConfig,
    env: Arc<dyn environment::Provider>,
    project: &str,
    location: &str,
    source: TokenSource,
    mut opts: Vec<Opt>,
) -> Result<crate::provider::openai::Client> {
    // Go `deepcopy.Value`; Rust's Clone is deep for owned state.
    let mut oai_cfg = cfg;
    oai_cfg.base_url = openai_base_url(project, location);
    oai_cfg.token_key = String::new();

    // Strip Vertex-specific provider_opts before handing off to the OpenAI
    // provider, and force the chat-completions API type.
    let o = oai_cfg.opts_mut();
    o.remove("project");
    o.remove("location");
    o.remove("publisher");
    o.insert("api_type".to_owned(), json!("openai_chatcompletions"));

    opts.push(options::with_token_source(source));
    crate::provider::openai::Client::new(ctx, oai_cfg, env, opts).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::environment::MapEnvProvider;
    use crate::httpclient::{
        context_with_session_id, session_id_from_context, HttpResult, Middleware, Next,
    };
    use crate::provider::options::{self, ModelOptions};
    use futures::StreamExt;
    use ruagent_core::provider::MessageStream;
    use serde_json::Value;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    /// The reply the mock server answers with — the same body Go's test
    /// wrapper returns (an Anthropic-shaped event plus the OpenAI terminator),
    /// so both publisher paths drain cleanly.
    const MOCK_SSE: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\ndata: [DONE]\n\n";

    fn mg_cfg(provider: &str, model: &str, opts: &[(&str, Value)]) -> ModelConfig {
        let mut c = ModelConfig::new(provider, model);
        for (k, v) in opts {
            c.opts_mut().insert((*k).to_owned(), v.clone());
        }
        c
    }

    fn no_env() -> Arc<dyn environment::Provider> {
        // Go `environment.NewNoEnvProvider`.
        Arc::new(MapEnvProvider::new(std::iter::empty::<(&str, &str)>()))
    }

    fn env(pairs: &[(&str, &str)]) -> Arc<MapEnvProvider> {
        Arc::new(MapEnvProvider::new(
            pairs.iter().map(|&(k, v)| (k, v)),
        ))
    }

    /// Go's test `roundTripperFunc` wrapper: records the request it observes
    /// (host + path), then redirects scheme/host/port to the local mock
    /// server like Go's test wrapper does, so tests stay off the network.
    ///
    /// Placement note: on the Anthropic path the vertex client splices the
    /// wrapper innermost, so it observes the rewritten URL and the bearer
    /// header; on the OpenAI path `openai::Client` applies it outermost
    /// (before the bearer middleware), so the Authorization assertion is
    /// made server-side on the mock instead. Same observable facts, split
    /// across two observation points (documented deviation).
    struct RecordRedirect {
        recorded: Arc<Mutex<Vec<(String, String)>>>,
        target: reqwest::Url,
    }

    #[async_trait::async_trait]
    impl Middleware for RecordRedirect {
        async fn handle(
            &self,
            ctx: &Context,
            mut req: reqwest::Request,
            next: Next<'_>,
        ) -> HttpResult {
            self.recorded.lock().unwrap().push((
                req.url().host_str().unwrap_or_default().to_owned(),
                req.url().path().to_owned(),
            ));
            let url = req.url_mut();
            let _ = url.set_scheme(self.target.scheme().to_string().as_str());
            let _ = url.set_host(self.target.host_str());
            let _ = url.set_port(self.target.port());
            next.run(ctx, req).await
        }
    }

    /// Mounts a POST mock that records the Authorization header it receives
    /// and answers with [`MOCK_SSE`].
    async fn mount_recording_sse(auths: Arc<Mutex<Vec<String>>>) -> MockServer {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(move |req: &Request| {
                let auth = req
                    .headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                auths.lock().unwrap().push(auth);
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(MOCK_SSE)
            })
            .mount(&srv)
            .await;
        srv
    }

    /// Go `drain`: consumes the stream, ignoring errors.
    async fn drain(stream: MessageStream) {
        let mut stream = stream;
        while let Some(r) = stream.next().await {
            let _ = r;
        }
    }

    async fn hello(client: &Client) {
        let stream = client
            .create_chat_completion_stream(
                &Context::background(),
                &[Message::new(ruagent_core::chat::MessageRole::User, "hello")],
                &[],
            )
            .await
            .unwrap();
        drain(stream).await;
    }

    // The OpenAI-compatible client resolves a fresh token per request: the
    // construction probe burns token-1, so the two requests carry token-2
    // and token-3.
    #[tokio::test]
    async fn test_openai_client_refreshes_token() {
        let auths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let srv = mount_recording_sse(auths.clone()).await;

        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let source: TokenSource = Arc::new(move |_| {
            let counter = counter.clone();
            Box::pin(async move {
                Ok(format!(
                    "token-{}",
                    counter.fetch_add(1, Ordering::SeqCst) + 1
                ))
            })
        });

        let recorded: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let client = Client::OpenAi(
            new_openai_client_with_token_source(
                &Context::background(),
                mg_cfg("google", "meta/test-model", &[("publisher", json!("meta"))]),
                no_env(),
                "test-project",
                "us-central1",
                source,
                vec![options::with_http_transport_wrapper(Arc::new(RecordRedirect {
                    recorded: recorded.clone(),
                    target: srv.uri().parse().unwrap(),
                }))],
            )
            .await
            .unwrap(),
        );

        for _ in 0..2 {
            hello(&client).await;
        }

        assert_eq!(
            *auths.lock().unwrap(),
            vec!["Bearer token-2".to_owned(), "Bearer token-3".to_owned()],
            "the token is refreshed per request"
        );
    }

    // An explicit token source replaces ADC for every Model Garden publisher
    // and is resolved with the request context.
    #[tokio::test]
    async fn test_new_client_with_token_source() {
        for (publisher, model, want_path) in [
            (
                "meta",
                "meta/llama-4-maverick-17b-128e-instruct-maas",
                "/v1beta1/projects/test-project/locations/us-central1/endpoints/openapi/chat/completions",
            ),
            (
                "anthropic",
                "claude-sonnet-4-6",
                "/v1/projects/test-project/locations/us-central1/publishers/anthropic/models/claude-sonnet-4-6:streamRawPredict",
            ),
        ] {
            let auths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let srv = mount_recording_sse(auths.clone()).await;
            let recorded: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
            let sessions: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let source: TokenSource = {
                let sessions = sessions.clone();
                Arc::new(move |ctx: &Context| {
                    let session = session_id_from_context(ctx).to_owned();
                    let sessions = sessions.clone();
                    Box::pin(async move {
                        sessions.lock().unwrap().push(session);
                        Ok("explicit-token".to_string())
                    })
                })
            };
            let client = new_client_with_token_source(
                Context::background(),
                mg_cfg(
                    "google",
                    model,
                    &[
                        ("publisher", json!(publisher)),
                        ("project", json!("test-project")),
                        ("location", json!("us-central1")),
                    ],
                ),
                no_env(),
                Some(source),
                vec![options::with_http_transport_wrapper(Arc::new(RecordRedirect {
                    recorded: recorded.clone(),
                    target: srv.uri().parse().unwrap(),
                }))],
            )
            .await
            .unwrap();

            let ctx = context_with_session_id(&Context::background(), "session-1");
            let stream = client
                .create_chat_completion_stream(
                    &ctx,
                    &[Message::new(ruagent_core::chat::MessageRole::User, "hello")],
                    &[],
                )
                .await
                .unwrap();
            drain(stream).await;

            // The construction probe sees no session; the request carries it.
            assert_eq!(
                *sessions.lock().unwrap(),
                vec!["".to_owned(), "session-1".to_owned()],
                "{publisher}: the token is resolved with the request context"
            );
            assert_eq!(
                *recorded.lock().unwrap(),
                vec![(
                    "us-central1-aiplatform.googleapis.com".to_owned(),
                    want_path.to_owned()
                )],
                "{publisher}: rewritten endpoint"
            );
            assert_eq!(
                *auths.lock().unwrap(),
                vec!["Bearer explicit-token".to_owned()],
                "{publisher}: bearer auth reaches the endpoint"
            );
        }
    }

    #[tokio::test]
    async fn test_openai_base_url() {
        for (location, host) in [
            ("us-central1", "us-central1-aiplatform.googleapis.com"),
            ("global", "aiplatform.googleapis.com"),
            ("us", "aiplatform.us.rep.googleapis.com"),
            ("eu", "aiplatform.eu.rep.googleapis.com"),
        ] {
            assert_eq!(
                format!("https://{host}/v1beta1/projects/my-project/locations/{location}/endpoints/openapi"),
                openai_base_url("my-project", location),
                "{location}"
            );
        }
    }

    #[tokio::test]
    async fn test_is_model_garden_config() {
        struct Row {
            name: &'static str,
            cfg: Option<ModelConfig>,
            want: bool,
        }
        for row in [
            Row {
                name: "nil config",
                cfg: None,
                want: false,
            },
            Row {
                name: "no provider_opts",
                cfg: Some(mg_cfg("google", "gemini-2.5-flash", &[])),
                want: false,
            },
            Row {
                name: "no publisher",
                cfg: Some(mg_cfg(
                    "google",
                    "gemini-2.5-flash",
                    &[("project", json!("my-project")), ("location", json!("us-central1"))],
                )),
                want: false,
            },
            Row {
                name: "publisher=google",
                cfg: Some(mg_cfg(
                    "google",
                    "gemini-2.5-flash",
                    &[
                        ("project", json!("my-project")),
                        ("location", json!("us-central1")),
                        ("publisher", json!("google")),
                    ],
                )),
                want: false,
            },
            Row {
                name: "publisher=anthropic",
                cfg: Some(mg_cfg(
                    "google",
                    "claude-sonnet-4-20250514",
                    &[
                        ("project", json!("my-project")),
                        ("location", json!("us-east5")),
                        ("publisher", json!("anthropic")),
                    ],
                )),
                want: true,
            },
            Row {
                name: "publisher=meta",
                cfg: Some(mg_cfg(
                    "google",
                    "meta/llama-4-maverick-17b-128e-instruct-maas",
                    &[
                        ("project", json!("my-project")),
                        ("location", json!("us-central1")),
                        ("publisher", json!("meta")),
                    ],
                )),
                want: true,
            },
        ] {
            assert_eq!(
                is_model_garden_config(row.cfg.as_ref()),
                row.want,
                "{}",
                row.name
            );
        }
    }

    #[tokio::test]
    async fn test_with_models_dev_provider() {
        struct Row {
            name: &'static str,
            cfg: ModelConfig,
            want_provider: &'static str,
        }
        for row in [
            Row {
                name: "anthropic publisher rewrites Provider to anthropic",
                cfg: mg_cfg("google", "claude-sonnet-4-20250514", &[("publisher", json!("anthropic"))]),
                want_provider: "anthropic",
            },
            Row {
                name: "meta publisher rewrites Provider to google-vertex",
                cfg: mg_cfg("google", "meta/llama-4-maverick-17b-128e-instruct-maas", &[("publisher", json!("meta"))]),
                want_provider: "google-vertex",
            },
            Row {
                name: "mistral publisher rewrites Provider to google-vertex",
                cfg: mg_cfg("google", "mistral/mistral-large-2411", &[("publisher", json!("mistral"))]),
                want_provider: "google-vertex",
            },
            Row {
                name: "anthropic publisher is case-folded",
                cfg: mg_cfg("google", "claude-sonnet-4-20250514", &[("publisher", json!("Anthropic"))]),
                want_provider: "anthropic",
            },
            Row {
                name: "publisher with surrounding whitespace is trimmed",
                cfg: mg_cfg("google", "claude-sonnet-4-20250514", &[("publisher", json!("  anthropic  "))]),
                want_provider: "anthropic",
            },
            Row {
                name: "missing publisher leaves Provider untouched",
                cfg: mg_cfg("google", "gemini-2.5-flash", &[]),
                want_provider: "google",
            },
            Row {
                name: "empty publisher leaves Provider untouched",
                cfg: mg_cfg("google", "gemini-2.5-flash", &[("publisher", json!(""))]),
                want_provider: "google",
            },
        ] {
            let original_provider = row.cfg.provider.clone();
            let original_publisher = row.cfg.opt_str("publisher").map(str::to_owned);

            // Go's `NotSame` pointer assertion maps to "the input is not
            // mutated" — Rust's Clone is a value copy.
            let got = with_models_dev_provider(&row.cfg);
            assert_eq!(got.provider, row.want_provider, "{}", row.name);

            assert_eq!(
                row.cfg.provider, original_provider,
                "{}: input cfg.provider was mutated",
                row.name
            );
            assert_eq!(
                row.cfg.opt_str("publisher"),
                original_publisher.as_deref(),
                "{}: input cfg.provider_opts[publisher] was mutated",
                row.name
            );
        }
    }

    // Pins the bug fix for issue #2740: the underlying provider client must
    // compute its capability-lookup ID in a form that exists in the models.dev
    // database. Anthropic Claude keys under "anthropic/<model>"; other
    // publishers key under "google-vertex/<publisher>/<model>" with the
    // publisher prefix kept exactly once.
    #[tokio::test]
    async fn test_with_models_dev_provider_capability_lookup_ids() {
        for (name, cfg, want_id) in [
            (
                "anthropic claude",
                mg_cfg(
                    "google",
                    "claude-sonnet-4-20250514",
                    &[
                        ("project", json!("my-project")),
                        ("location", json!("us-east5")),
                        ("publisher", json!("anthropic")),
                    ],
                ),
                "anthropic/claude-sonnet-4-20250514",
            ),
            (
                "meta llama keeps the meta/ prefix exactly once",
                mg_cfg(
                    "google",
                    "meta/llama-4-maverick-17b-128e-instruct-maas",
                    &[
                        ("project", json!("my-project")),
                        ("location", json!("us-central1")),
                        ("publisher", json!("meta")),
                    ],
                ),
                "google-vertex/meta/llama-4-maverick-17b-128e-instruct-maas",
            ),
            (
                "mistral keeps its mistral/ prefix exactly once",
                mg_cfg(
                    "google",
                    "mistral/mistral-large-2411",
                    &[
                        ("project", json!("my-project")),
                        ("location", json!("us-central1")),
                        ("publisher", json!("mistral")),
                    ],
                ),
                "google-vertex/mistral/mistral-large-2411",
            ),
        ] {
            let rewritten = with_models_dev_provider(&cfg);
            assert_eq!(
                format!("{}/{}", rewritten.provider, rewritten.display_or_model()),
                want_id,
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn test_publisher() {
        for (name, cfg, want) in [
            ("nil config", None, ""),
            (
                "no provider_opts",
                Some(ModelConfig::default()),
                "",
            ),
            (
                "anthropic",
                Some(mg_cfg("", "", &[("publisher", json!("anthropic"))])),
                "anthropic",
            ),
            (
                "non-string value",
                Some(mg_cfg("", "", &[("publisher", json!(42))])),
                "",
            ),
        ] {
            assert_eq!(publisher(cfg.as_ref()), want, "{name}");
        }
    }

    #[tokio::test]
    async fn test_valid_gcp_identifier() {
        for s in ["my-project", "us-central1", "project123", "ab"] {
            assert!(valid_gcp_identifier(s), "expected {s:?} to be valid");
        }
        for s in ["", "A", "../foo", "my project", "a", "123abc", "my_project/../../evil"] {
            assert!(!valid_gcp_identifier(s), "expected {s:?} to be invalid");
        }
    }

    #[tokio::test]
    async fn test_resolve_project_location() {
        struct Row {
            name: &'static str,
            cfg: Option<ModelConfig>,
            env: Vec<(&'static str, &'static str)>,
            want_project: &'static str,
            want_loc: &'static str,
            want_err: &'static str,
        }
        for row in [
            Row {
                name: "nil config",
                cfg: None,
                env: vec![],
                want_project: "",
                want_loc: "",
                want_err: "model configuration is required",
            },
            Row {
                name: "from provider_opts",
                cfg: Some(mg_cfg(
                    "google",
                    "",
                    &[("project", json!("my-project")), ("location", json!("us-central1"))],
                )),
                env: vec![],
                want_project: "my-project",
                want_loc: "us-central1",
                want_err: "",
            },
            Row {
                name: "from env vars",
                cfg: Some(mg_cfg("google", "", &[])),
                env: vec![
                    ("GOOGLE_CLOUD_PROJECT", "env-project"),
                    ("GOOGLE_CLOUD_LOCATION", "europe-west1"),
                ],
                want_project: "env-project",
                want_loc: "europe-west1",
                want_err: "",
            },
            Row {
                name: "provider_opts wins over env",
                cfg: Some(mg_cfg(
                    "google",
                    "",
                    &[("project", json!("opts-project")), ("location", json!("us-east5"))],
                )),
                env: vec![
                    ("GOOGLE_CLOUD_PROJECT", "env-project"),
                    ("GOOGLE_CLOUD_LOCATION", "europe-west1"),
                ],
                want_project: "opts-project",
                want_loc: "us-east5",
                want_err: "",
            },
            Row {
                name: "env var expansion in provider_opts",
                cfg: Some(mg_cfg(
                    "google",
                    "",
                    &[("project", json!("${MY_PROJECT}")), ("location", json!("${MY_LOC}"))],
                )),
                env: vec![("MY_PROJECT", "expanded-project"), ("MY_LOC", "us-central1")],
                want_project: "expanded-project",
                want_loc: "us-central1",
                want_err: "",
            },
            Row {
                name: "unset env var in expansion fails",
                cfg: Some(mg_cfg(
                    "google",
                    "",
                    &[("project", json!("${MISSING}")), ("location", json!("us-central1"))],
                )),
                env: vec![],
                want_project: "",
                want_loc: "",
                want_err: "expanding project",
            },
            Row {
                name: "missing project",
                cfg: Some(mg_cfg("google", "", &[("location", json!("us-central1"))])),
                env: vec![],
                want_project: "",
                want_loc: "",
                want_err: "requires a GCP project",
            },
            Row {
                name: "missing location",
                cfg: Some(mg_cfg("google", "", &[("project", json!("my-project"))])),
                env: vec![],
                want_project: "",
                want_loc: "",
                want_err: "requires a GCP location",
            },
            Row {
                name: "url-injection attempt in project",
                cfg: Some(mg_cfg(
                    "google",
                    "",
                    &[("project", json!("../../evil")), ("location", json!("us-central1"))],
                )),
                env: vec![],
                want_project: "",
                want_loc: "",
                want_err: "invalid GCP project ID",
            },
            Row {
                name: "url-injection attempt in location",
                cfg: Some(mg_cfg(
                    "google",
                    "",
                    &[("project", json!("my-project")), ("location", json!("us-central1/../evil"))],
                )),
                env: vec![],
                want_project: "",
                want_loc: "",
                want_err: "invalid GCP location",
            },
            Row {
                name: "uppercase rejected",
                cfg: Some(mg_cfg(
                    "google",
                    "",
                    &[("project", json!("MY-PROJECT")), ("location", json!("us-central1"))],
                )),
                env: vec![],
                want_project: "",
                want_loc: "",
                want_err: "invalid GCP project ID",
            },
        ] {
            let e = env(&row.env);
            let got = resolve_project_location(&Context::background(), row.cfg.as_ref(), e.as_ref()).await;
            if !row.want_err.is_empty() {
                let Err(err) = got else {
                    panic!(
                        "{}: expected error containing {:?}, got nil",
                        row.name, row.want_err
                    );
                };
                let msg = err.to_string();
                assert!(
                    msg.contains(row.want_err),
                    "{}: expected error containing {:?}, got {msg:?}",
                    row.name,
                    row.want_err
                );
                continue;
            }
            let (project, location) = got.unwrap_or_else(|e| panic!("{}: unexpected error: {e}", row.name));
            assert_eq!(project, row.want_project, "{}", row.name);
            assert_eq!(location, row.want_loc, "{}", row.name);
        }
    }

    // Options are applied exactly once even though the token source is set
    // from inside the option and the client is then reconstructed from the
    // applied options.
    #[tokio::test]
    async fn test_new_client_applies_options_once() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let source: TokenSource = Arc::new(|_| Box::pin(async { Ok("token".to_string()) }));
        // Go wraps `options.WithTokenSource(...)` inside the counting func;
        // the Rust option is composed the same way.
        let inner: Opt = options::with_token_source(source);
        let counting: Opt = Some(Arc::new(move |o: &mut ModelOptions| {
            counter.fetch_add(1, Ordering::SeqCst);
            if let Some(f) = inner.as_ref() {
                f(o);
            }
        }));
        let client = new_client(
            Context::background(),
            mg_cfg(
                "google",
                "claude-sonnet-4-6",
                &[
                    ("publisher", json!("anthropic")),
                    ("project", json!("test-project")),
                    ("location", json!("us-east5")),
                ],
            ),
            no_env(),
            vec![counting],
        )
        .await
        .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(
            matches!(client, Client::Anthropic(_)),
            "the anthropic publisher routes to the vertex client"
        );
    }
}