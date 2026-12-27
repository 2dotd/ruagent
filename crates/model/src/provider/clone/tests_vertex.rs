//! Ports of `pkg/model/provider/clone_vertex_test.go`.
//!
//! Deviations from Go:
//! - The ADC subtest of `TestCloneVertexNativeDispatch` is skipped: this
//!   build has no Google auth stack, so `GOOGLE_APPLICATION_CREDENTIALS`
//!   files are never read (vertexai documents the deviation at the ADC
//!   call sites). The token-source flow covers the same dispatch, host,
//!   path, and body assertions instead, including the dispatch-config checks
//!   (`Provider == "anthropic"`, `CloneSource().Provider == "google"`,
//!   project/location, `NoThinking()`), which are not ADC-specific.
//! - `TestCloneVertexRejectsUncopyableConfiguration` is skipped: Go rejects
//!   uncopyable provider opts with `ErrUncopyableConfig`, which has no Rust
//!   counterpart (owned `ModelConfig` clones are deep and infallible; see
//!   the clone module header).
//! - The Model Garden sibling test's registry returns the shared `original`
//!   leaf from Go's google factory; Rust factories must be `'static`, so the
//!   router's google factory reconstructs a client with the injected token
//!   source. The sibling-auth assertions (fallback uses the sibling key,
//!   the Vertex transport is never called for the fallback) are unchanged.
//! - Go captures wire bodies inside the RoundTripper and asserts there; Rust
//!   records requests in the transport-wrapper middleware and asserts after
//!   draining, since panicking inside middleware is unreliable.
//! - On the OpenAI-compatible Model Garden path the Rust transport wrapper
//!   is the outermost middleware (`ModelOptions::wrap_transport`), so a
//!   short-circuiting capture cannot observe the bearer header that the
//!   inner `TokenAuthMiddleware` would set; Go's RoundTripper wrapper sits
//!   below all middleware and sees it. That header assertion is replaced by
//!   the token-source probe counter plus the sibling-auth wiremock check.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::StreamExt;
use ruagent_core::chat::Message;
use ruagent_core::Context;
use serde_json::{json, Value};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::clone;
use crate::config::environment::{self, MapEnvProvider};
use crate::config::{
    ModelConfig, ModelConfigExt, ProviderConfig, Providers, RoutingRule, ThinkingBudget,
};
use crate::httpclient::{
    context_with_session_id, session_id_from_context, HttpResult, Middleware, Next,
};
use crate::provider::contracts::ModelProvider;
use crate::provider::factory::{adapt, Factory, Registry};
use crate::provider::options::{self, TokenSource};
use crate::provider::vertexai::modelgarden;

const MESSAGE_STOP_SSE: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
const OPENAI_DONE_SSE: &str = "data: [DONE]\n\n";

/// One request observed by the capture middleware.
#[derive(Clone)]
struct Captured {
    /// Go `httpclient.SessionIDFromContext(req.Context())`.
    session_id: String,
    host: String,
    path: String,
    authorization: String,
    x_api_key: String,
    body: Vec<u8>,
}

/// Go `cloneRoundTripper`: records every request reaching the wire and
/// answers with a canned SSE success. RU's seam is the transport-wrapper
/// middleware (reqwest has no RoundTripper injection point).
struct CaptureWrapper {
    captured: Arc<Mutex<Vec<Captured>>>,
    sse: &'static str,
}

#[async_trait]
impl Middleware for CaptureWrapper {
    async fn handle(&self, ctx: &Context, req: reqwest::Request, _next: Next<'_>) -> HttpResult {
        self.captured.lock().unwrap().push(Captured {
            session_id: session_id_from_context(ctx).to_owned(),
            host: req.url().host_str().unwrap_or_default().to_owned(),
            path: req.url().path().to_owned(),
            authorization: req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned(),
            x_api_key: req
                .headers()
                .get("x-api-key")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned(),
            body: req
                .body()
                .and_then(|b| b.as_bytes())
                .unwrap_or_default()
                .to_vec(),
        });
        let rebuilt = http::Response::builder()
            .status(200)
            .header(http::header::CONTENT_TYPE, "text/event-stream")
            .body(self.sse.as_bytes().to_vec())
            .unwrap();
        Ok(reqwest::Response::from(rebuilt))
    }
}

fn capture(sse: &'static str) -> (Arc<CaptureWrapper>, Arc<Mutex<Vec<Captured>>>) {
    let captured: Arc<Mutex<Vec<Captured>>> = Arc::new(Mutex::new(Vec::new()));
    (
        Arc::new(CaptureWrapper {
            captured: captured.clone(),
            sse,
        }),
        captured,
    )
}

/// Go `vertexCloneConfig`.
fn vertex_clone_config(location: &str) -> ModelConfig {
    let mut cfg = ModelConfig::new("google", "claude-sonnet-4-6");
    cfg.bypass_models_gateway = true;
    cfg.thinking_budget = Some(ThinkingBudget::tokens(2048));
    cfg.provider_opts
        .insert("publisher".into(), json!("anthropic"));
    cfg.provider_opts
        .insert("project".into(), json!("test-project"));
    cfg.provider_opts.insert("location".into(), json!(location));
    cfg.provider_opts
        .insert("top_k".into(), json!(9007199254740993i64));
    cfg.provider_opts.insert(
        "numeric".into(),
        json!({"unsigned": 18446744073709551615u64}),
    );
    cfg
}

/// Go `assertVertexNumericConfig`: numeric provider opts survive clones in
/// both the dispatch config and the clone source.
fn assert_vertex_numeric_config(p: &Arc<dyn ModelProvider>) {
    let base = p.base_config();
    for model in [&base.model_config, base.clone_source()] {
        assert_eq!(
            model.provider_opts["top_k"],
            json!(9007199254740993i64),
            "top_k must survive the clone"
        );
        assert_eq!(
            model.provider_opts["numeric"]["unsigned"],
            json!(18446744073709551615u64),
            "numeric opts must survive the clone"
        );
    }
}

/// Go drains until `Recv` errors (the canned SSE ends the stream).
async fn drain(p: &Arc<dyn ModelProvider>, ctx: &Context) {
    let mut stream = p
        .create_chat_completion_stream(ctx, &[Message::user("hello")], &[])
        .await
        .expect("stream creation must succeed");
    while let Some(item) = stream.next().await {
        if item.is_err() {
            break;
        }
    }
}

/// A factory that always fails construction, mirroring Go's `t.Fatal`
/// guard against direct Anthropic dispatch.
fn failing_factory(message: &'static str) -> Factory {
    adapt(
        move |_ctx: Context,
              _cfg: ModelConfig,
              _env: Arc<dyn environment::Provider>,
              _opts: Vec<options::Opt>| {
            async move { Err::<modelgarden::Client, _>(ruagent_core::Error::Provider(message.into())) }
        },
    )
}

// Go TestCloneVertexNativeDispatch ("contextual token source" subtest):
// cloned Vertex-Anthropic clients keep the stored token source, resolve it
// per request with the request context (so session IDs reach the source),
// and honour per-location hosts. The clone thinks off with a floored cap;
// the original keeps its thinking budget and drops top_k.
#[tokio::test]
async fn clone_vertex_contextual_token_source() {
    for location in ["us-east5", "global", "eu"] {
        let sessions: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let source: TokenSource = {
            let sessions = sessions.clone();
            Arc::new(move |ctx: &Context| {
                let sid = session_id_from_context(ctx).to_owned();
                let sessions = sessions.clone();
                Box::pin(async move {
                    sessions.lock().unwrap().push(sid);
                    Ok("oauth-token".to_owned())
                })
            })
        };
        let (wrapper, captured) = capture(MESSAGE_STOP_SSE);
        let calls = Arc::new(AtomicUsize::new(0));
        let google: Factory = {
            let calls = calls.clone();
            let source = source.clone();
            adapt(move |ctx, cfg, env, mut opts| {
                // Go injects the source only on the first construction;
                // clones receive it through re-emitted options.
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    opts.push(options::with_token_source(source.clone()));
                }
                modelgarden::new_client(ctx, cfg, env, opts)
            })
        };
        let registry = Registry::new(
            [
                ("google".to_string(), google),
                (
                    "anthropic".to_string(),
                    failing_factory("direct Anthropic dispatch"),
                ),
            ]
            .into_iter()
            .collect(),
        );
        let cfg = vertex_clone_config(location);
        let original = registry
            .new_provider(
                &Context::background(),
                &cfg,
                Arc::new(MapEnvProvider::new([(
                    "ANTHROPIC_API_KEY",
                    "must-not-leak",
                )])),
                vec![
                    options::with_gateway("https://ignored-gateway.example"),
                    options::with_http_transport_wrapper(wrapper),
                ],
            )
            .await
            .unwrap_or_else(|e| panic!("{location}: {e}"));
        let mut cloned = clone(
            &Context::background(),
            original.clone(),
            vec![
                options::with_no_thinking(),
                options::with_max_tokens(128),
                options::with_structured_output(None),
            ],
        )
        .await
        .unwrap_or_else(|e| panic!("{location}: {e}"));
        cloned = clone(
            &Context::background(),
            cloned,
            vec![options::with_generating_title()],
        )
        .await
        .unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "{location}: original + two clones"
        );
        assert_vertex_numeric_config(&original);
        assert_vertex_numeric_config(&cloned);
        // Go's ADC subtest dispatch assertions (not ADC-specific): the clone
        // dispatches through the Anthropic publisher while its clone source
        // keeps the google provider and the configured project/location.
        let clone_cfg = cloned.base_config();
        assert_eq!(clone_cfg.model_config.provider, "anthropic", "{location}");
        assert_eq!(clone_cfg.clone_source().provider, "google", "{location}");
        assert_eq!(
            clone_cfg.clone_source().provider_opts["project"],
            json!("test-project"),
            "{location}"
        );
        assert_eq!(
            clone_cfg.clone_source().provider_opts["location"],
            json!(location),
            "{location}"
        );
        assert!(clone_cfg.model_options.no_thinking(), "{location}");

        let base_ctx = context_with_session_id(&Context::background(), "base-session");
        drain(&original, &base_ctx).await;
        let clone_ctx = context_with_session_id(&Context::background(), "clone-session");
        drain(&cloned, &clone_ctx).await;

        let expected_host = match location {
            "global" => "aiplatform.googleapis.com".to_owned(),
            "eu" => "aiplatform.eu.rep.googleapis.com".to_owned(),
            _ => format!("{location}-aiplatform.googleapis.com"),
        };
        let reqs = captured.lock().unwrap().clone();
        assert_eq!(reqs.len(), 2, "{location}: two wire calls");
        for req in &reqs {
            assert_eq!(req.host, expected_host, "{location}");
            assert_eq!(
                req.path,
                format!(
                    "/v1/projects/test-project/locations/{location}/publishers/anthropic/models/claude-sonnet-4-6:streamRawPredict"
                ),
                "{location}"
            );
            assert_eq!(req.authorization, "Bearer oauth-token", "{location}");
            assert!(req.x_api_key.is_empty(), "{location}");
            let payload: Value = serde_json::from_slice(&req.body).unwrap();
            assert_eq!(
                payload["anthropic_version"],
                json!("vertex-2023-10-16"),
                "{location}"
            );
            assert!(payload.get("model").is_none(), "{location}: {payload}");
            if req.session_id == "clone-session" {
                // The clone-session request: thinking off, floored cap,
                // top_k sent.
                assert!(payload.get("thinking").is_none(), "{location}");
                assert_eq!(payload["max_tokens"], json!(256), "{location}");
                assert_eq!(payload["top_k"], json!(9007199254740993i64));
            } else {
                assert!(payload.get("thinking").is_some(), "{location}");
                assert!(payload.get("top_k").is_none(), "{location}");
            }
        }
        // Three construction probes (no session) plus one call per request.
        assert_eq!(
            *sessions.lock().unwrap(),
            vec!["", "", "", "base-session", "clone-session"],
            "{location}"
        );
    }
}

// Go TestCloneModelGardenCompatibleTransportAndSiblingAuth: Model Garden
// OpenAI-compatible clones keep the stored OAuth source and exact_limit
// extra body; a router sibling's OAuth key never leaks into the Vertex
// transport, and unmatched fallbacks stay on the sibling provider.
#[tokio::test]
async fn clone_model_garden_compatible_transport_and_sibling_auth() {
    let mut cfg = ModelConfig::new("google", "meta/llama-test");
    cfg.provider_opts.insert("publisher".into(), json!("meta"));
    cfg.provider_opts
        .insert("project".into(), json!("test-project"));
    cfg.provider_opts
        .insert("location".into(), json!("us-central1"));
    cfg.provider_opts.insert(
        "extra_body".into(),
        json!({"exact_limit": 9007199254740993i64}),
    );

    let sources = Arc::new(AtomicUsize::new(0));
    let source: TokenSource = {
        let sources = sources.clone();
        Arc::new(move |_ctx: &Context| {
            let sources = sources.clone();
            Box::pin(async move {
                sources.fetch_add(1, Ordering::SeqCst);
                Ok("vertex-only".to_owned())
            })
        })
    };
    let (wrapper, captured) = capture(OPENAI_DONE_SSE);
    let registry = Registry::new(
        [
            ("google".to_string(), adapt(modelgarden::new_client)),
            (
                "openai".to_string(),
                adapt(crate::provider::openai::new_client),
            ),
        ]
        .into_iter()
        .collect(),
    );
    let original = registry
        .new_provider(
            &Context::background(),
            &cfg,
            Arc::new(MapEnvProvider::default()),
            vec![
                options::with_token_source(source.clone()),
                options::with_http_transport_wrapper(wrapper),
            ],
        )
        .await
        .unwrap();
    let cloned = clone(
        &Context::background(),
        original.clone(),
        vec![options::with_no_thinking()],
    )
    .await
    .unwrap();
    for p in [&original, &cloned] {
        let base = p.base_config();
        assert_eq!(
            base.clone_source().provider_opts["extra_body"]["exact_limit"],
            json!(9007199254740993i64),
            "clone source must keep exact_limit"
        );
        assert_eq!(
            base.model_config.provider_opts["extra_body"]["exact_limit"],
            json!(9007199254740993i64),
            "dispatch config must keep exact_limit"
        );
        drain(p, &Context::background()).await;
    }
    let reqs = captured.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2, "original + clone");
    for req in &reqs {
        assert_eq!(req.host, "us-central1-aiplatform.googleapis.com");
        assert_eq!(
            req.path,
            "/v1beta1/projects/test-project/locations/us-central1/endpoints/openapi/chat/completions"
        );
        // No Authorization assertion: the outermost wrapper sees the request
        // before the inner bearer middleware (see file header).
        let payload: Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(payload["exact_limit"], json!(9007199254740993i64));
    }
    assert!(
        sources.load(Ordering::SeqCst) > 0,
        "token source must be used"
    );

    // A leaf's stored OAuth source must not enter a router's sibling
    // options: the fallback request stays on the sibling provider and its
    // own key.
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(OPENAI_DONE_SSE),
        )
        .mount(&srv)
        .await;
    let google_router_factory: Factory = {
        let source = source.clone();
        adapt(move |ctx, cfg, env, mut opts| {
            opts.push(options::with_token_source(source.clone()));
            modelgarden::new_client(ctx, cfg, env, opts)
        })
    };
    let factories = Registry::new(
        [
            ("google".to_string(), google_router_factory),
            (
                "openai".to_string(),
                adapt(crate::provider::openai::new_client),
            ),
        ]
        .into_iter()
        .collect(),
    );
    let mut router_cfg = ModelConfig::new("openai", "gpt-4o");
    router_cfg.routing.push(RoutingRule {
        model: "vertex".into(),
        examples: vec!["vertex".into()],
    });
    let mut models = HashMap::new();
    models.insert("vertex".into(), cfg.clone());
    let mut providers = Providers::new();
    providers.insert(
        "openai".into(),
        ProviderConfig {
            base_url: srv.uri(),
            token_key: "OPENAI_API_KEY".into(),
            ..Default::default()
        },
    );
    let router = factories
        .new_with_models(
            &Context::background(),
            &router_cfg,
            Some(&models),
            Arc::new(MapEnvProvider::new([("OPENAI_API_KEY", "sibling-key")])),
            vec![options::with_providers(providers)],
        )
        .await
        .unwrap();
    let router = clone(
        &Context::background(),
        router,
        vec![options::with_no_thinking()],
    )
    .await
    .unwrap();
    let mut stream = router
        .create_chat_completion_stream(
            &Context::background(),
            &[Message::user("unmatched fallback request")],
            &[],
        )
        .await
        .unwrap();
    while let Some(item) = stream.next().await {
        if item.is_err() {
            break;
        }
    }
    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1, "fallback must reach the sibling once");
    assert_eq!(
        reqs[0]
            .headers
            .get("authorization")
            .and_then(|h| h.to_str().ok())
            .unwrap_or_default(),
        "Bearer sibling-key",
        "fallback must use the sibling key"
    );
    let reqs = captured.lock().unwrap();
    assert_eq!(reqs.len(), 2, "fallback must not call the Vertex transport");
}
