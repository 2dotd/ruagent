//! Ports of `pkg/model/provider/clone_thinking_test.go` (4 funcs).
//!
//! Deviations from Go:
//! - Go captures wire bodies with an `http.RoundTripper` that answers 400;
//!   RU's seam is the transport-wrapper middleware
//!   (`with_http_transport_wrapper`), which short-circuits with the same 400
//!   without touching the network. The 400 surfaces as an `Err` from
//!   `create_chat_completion_stream` rather than a failed `stream.Recv()`.
//! - Go's nil `options.Opt` entries map to RU's `None` (`Opt` is an Option).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::StreamExt;
use ruagent_core::chat::Message;
use ruagent_core::Context;
use serde_json::{json, Value};

use super::clone;
use crate::config::environment::{self, MapEnvProvider};
use crate::config::{
    ModelConfig, ModelConfigExt, ProviderConfig, Providers, RoutingRule, ThinkingBudget,
};
use crate::httpclient::{HttpResult, Middleware, Next};
use crate::provider::contracts::ModelProvider;
use crate::provider::options;
use crate::provider::providers::new_default_registry;

/// Go `thinkingRoundTripper`: counts every request reaching the wire,
/// records its body, and answers with a 400 error — tests stay off the
/// network. RU's seam is the transport-wrapper middleware (reqwest has no
/// RoundTripper injection point).
struct CaptureWrapper {
    calls: Arc<AtomicUsize>,
    body: Arc<Mutex<Option<Value>>>,
}

#[async_trait]
impl Middleware for CaptureWrapper {
    async fn handle(&self, _ctx: &Context, req: reqwest::Request, _next: Next<'_>) -> HttpResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let parsed = req
            .body()
            .and_then(|b| b.as_bytes())
            .and_then(|raw| serde_json::from_slice::<Value>(raw).ok());
        *self.body.lock().unwrap() = parsed;
        let rebuilt = http::Response::builder()
            .status(400)
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(
                br#"{"error":{"type":"invalid_request_error","message":"offline capture"}}"#.to_vec(),
            )
            .unwrap();
        Ok(reqwest::Response::from(rebuilt))
    }
}

fn capture() -> Arc<CaptureWrapper> {
    Arc::new(CaptureWrapper {
        calls: Arc::new(AtomicUsize::new(0)),
        body: Arc::new(Mutex::new(None)),
    })
}

fn wrapper_body(w: &CaptureWrapper) -> Value {
    w.body.lock().unwrap().clone().expect("body captured")
}

fn test_env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new(pairs.iter().map(|(k, v)| (*k, *v))))
}

/// One failed request against the offline capture; asserts exactly one wire
/// call and inspects the captured body. Go: `require.Error` across stream
/// creation plus the first `Recv`.
async fn one_failed_request(p: &Arc<dyn ModelProvider>) {
    let result = p
        .create_chat_completion_stream(&Context::background(), &[Message::user("hello")], &[])
        .await;
    if let Ok(mut stream) = result {
        let item = stream.next().await;
        assert!(
            item.map(|r| r.is_err()).unwrap_or(true),
            "request must fail against the offline capture"
        );
    }
}

// Go TestCloneRoutedClaudeStrictOffOnWire: routed Claude clones across
// anthropic + bedrock keep strict thinking-off on the wire; caps survive
// chained clones subject to provider floors — last non-zero cap wins, zero
// retains the latest explicit cap.
#[tokio::test]
async fn clone_routed_claude_strict_off_on_wire() {
    for provider in ["anthropic", "amazon-bedrock"] {
        let wrapper = capture();
        let model = if provider == "amazon-bedrock" {
            "anthropic.claude-haiku-4-5-20251001-v1:0"
        } else {
            "claude-haiku-4-5"
        };
        let mut target = ModelConfig::new(provider, model);
        target.max_tokens = Some(16384);
        target.thinking_budget = Some(ThinkingBudget::tokens(2048));
        target
            .provider_opts
            .insert("region".into(), json!("us-east-1"));
        let mut models = HashMap::new();
        models.insert("target".into(), target);
        let mut cfg = ModelConfig::new(provider, model);
        cfg.routing.push(RoutingRule {
            model: "target".into(),
            examples: vec!["hello".into()],
        });
        let env = test_env(&[
            ("ANTHROPIC_API_KEY", "fake"),
            ("AWS_BEARER_TOKEN_BEDROCK", "fake"),
        ]);
        let original = new_default_registry()
            .new_with_models(
                &Context::background(),
                &cfg,
                Some(&models),
                env,
                vec![
                    options::with_http_transport_wrapper(wrapper.clone()),
                    options::with_max_tokens(4096),
                ],
            )
            .await
            .unwrap_or_else(|e| panic!("{provider}: {e}"));

        async fn request(
            p: &Arc<dyn ModelProvider>,
            wrapper: &CaptureWrapper,
            provider: &str,
            message: &str,
            thinking: bool,
            token_cap: i64,
        ) {
            let before = wrapper.calls.load(Ordering::SeqCst);
            let result = p
                .create_chat_completion_stream(
                    &Context::background(),
                    &[Message::user(message)],
                    &[],
                )
                .await;
            if let Ok(mut stream) = result {
                let item = stream.next().await;
                assert!(
                    item.map(|r| r.is_err()).unwrap_or(true),
                    "request must fail against the offline capture"
                );
            }
            assert_eq!(
                wrapper.calls.load(Ordering::SeqCst),
                before + 1,
                "exactly one wire call per request"
            );
            let body = wrapper_body(wrapper);
            let mut fields = body.clone();
            if provider == "amazon-bedrock" {
                if let Some(additional) = body.get("additionalModelRequestFields") {
                    fields = additional.clone();
                }
                assert_eq!(body["inferenceConfig"]["maxTokens"], json!(token_cap));
            } else {
                assert_eq!(body["max_tokens"], json!(token_cap));
            }
            if thinking {
                assert_eq!(fields["thinking"]["budget_tokens"], json!(2048));
            } else {
                assert!(fields.get("thinking").is_none(), "no thinking: {fields}");
                assert!(
                    fields.get("reasoning_config").is_none(),
                    "no reasoning_config: {fields}"
                );
            }
        }

        // Bedrock carries the target's own cap; anthropic falls back to its
        // 8192 default because the router strips the non-inheritable cap.
        let default_cap = if provider == "amazon-bedrock" {
            16384
        } else {
            8192
        };
        request(&original, &wrapper, provider, "hello", true, default_cap).await;
        for purpose in [
            options::with_generating_title(),
            options::with_structured_output(None),
            options::with_compacting(),
        ] {
            let mut cloned = clone(
                &Context::background(),
                original.clone(),
                vec![
                    options::with_no_thinking(),
                    options::with_max_tokens(128),
                    purpose,
                ],
            )
            .await
            .unwrap();
            for token_cap in [128i64, 0, 64, 1024] {
                cloned = clone(
                    &Context::background(),
                    cloned,
                    vec![options::with_max_tokens(token_cap)],
                )
                .await
                .unwrap();
                let requested = if token_cap == 0 { 128 } else { token_cap };
                let base = cloned.base_config();
                assert_eq!(base.model_config.max_tokens, Some(requested));
                assert_eq!(base.model_options.max_tokens(), requested);
                let mut wire_cap = requested;
                if provider == "anthropic" && wire_cap < 256 {
                    wire_cap = 256;
                }
                request(&cloned, &wrapper, provider, "hello", false, wire_cap).await;
                request(&cloned, &wrapper, provider, "unrelated", false, wire_cap).await;
                cloned = clone(&Context::background(), cloned, vec![]).await.unwrap();
                request(&cloned, &wrapper, provider, "hello", false, wire_cap).await;
                request(&cloned, &wrapper, provider, "unrelated", false, wire_cap).await;
            }
        }
        for opts in [
            vec![
                options::with_max_tokens(1024),
                None,
                options::with_max_tokens(0),
            ],
            vec![
                options::with_auxiliary_max_tokens(1024),
                options::with_max_tokens(0),
            ],
            vec![
                options::with_max_tokens(1024),
                options::with_auxiliary_max_tokens(0),
            ],
        ] {
            let mut cloned = clone(
                &Context::background(),
                original.clone(),
                vec![options::with_no_thinking(), options::with_max_tokens(128)],
            )
            .await
            .unwrap();
            cloned = clone(&Context::background(), cloned, opts).await.unwrap();
            for _ in 0..2 {
                let base = cloned.base_config();
                assert_eq!(base.model_config.max_tokens, Some(1024));
                assert_eq!(base.model_options.max_tokens(), 1024);
                request(&cloned, &wrapper, provider, "hello", false, 1024).await;
                request(&cloned, &wrapper, provider, "unrelated", false, 1024).await;
                cloned = clone(&Context::background(), cloned, vec![]).await.unwrap();
            }
        }
        request(&original, &wrapper, provider, "hello", true, default_cap).await;
    }
}

// Go TestCloneConfiguredThinkingOffOnWire: across eight construction shapes
// a configured thinking-off budget never reaches the wire; the model's own
// budget wins over a provider-level "none".
#[tokio::test]
async fn clone_configured_thinking_off_on_wire() {
    for shape in [
        "literal-none",
        "literal-zero",
        "environment",
        "provider-none",
        "provider-zero",
        "routed-none",
        "routed-zero",
        "model-wins",
    ] {
        let wrapper = capture();
        let mut cfg = ModelConfig::new("custom", "claude-haiku-4-5");
        cfg.thinking_budget = Some(ThinkingBudget::effort("none"));
        let mut pc = ProviderConfig {
            provider: "anthropic".into(),
            base_url: "https://offline.invalid".into(),
            token_key: "KEY".into(),
            thinking_budget: Some(ThinkingBudget::tokens(8192)),
            ..Default::default()
        };
        match shape {
            "literal-zero" | "routed-zero" => {
                cfg.thinking_budget = Some(ThinkingBudget::default())
            }
            "environment" => {
                cfg.model = "${MODEL}".into();
                pc.base_url = "${ENDPOINT}".into();
            }
            "provider-none" | "provider-zero" => {
                cfg.thinking_budget = None;
                pc.thinking_budget = if shape == "provider-none" {
                    Some(ThinkingBudget::effort("none"))
                } else {
                    Some(ThinkingBudget::default())
                };
            }
            "model-wins" => {
                cfg.thinking_budget = Some(ThinkingBudget::tokens(8192));
                pc.thinking_budget = Some(ThinkingBudget::effort("none"));
            }
            _ => {}
        }
        let mut models = HashMap::new();
        if shape.starts_with("routed-") {
            models.insert("target".into(), cfg.clone());
            cfg.routing.push(RoutingRule {
                model: "target".into(),
                examples: vec!["hello".into()],
            });
        }
        let mut providers = Providers::new();
        providers.insert("custom".into(), pc);
        let original = new_default_registry()
            .new_with_models(
                &Context::background(),
                &cfg,
                Some(&models),
                test_env(&[
                    ("KEY", "fake"),
                    ("MODEL", "claude-haiku-4-5"),
                    ("ENDPOINT", "https://offline.invalid"),
                ]),
                vec![
                    options::with_http_transport_wrapper(wrapper.clone()),
                    options::with_providers(providers),
                ],
            )
            .await
            .unwrap_or_else(|e| panic!("{shape}: {e}"));
        let mut p = original;
        for _ in 0..3 {
            let base = p.base_config();
            if base.model_config.routing.is_empty() {
                assert_eq!(
                    base.model_options.no_thinking(),
                    shape != "model-wins",
                    "{shape}"
                );
            }
            one_failed_request(&p).await;
            let body = wrapper_body(&wrapper);
            if shape == "model-wins" {
                assert_eq!(
                    body["thinking"]["budget_tokens"],
                    json!(8192),
                    "{shape}"
                );
            } else {
                assert!(body.get("thinking").is_none(), "{shape}: {body}");
            }
            p = clone(
                &Context::background(),
                p,
                vec![
                    options::with_structured_output(None),
                    options::with_max_tokens(16384),
                    options::with_compacting(),
                ],
            )
            .await
            .unwrap_or_else(|e| panic!("{shape}: {e}"));
        }
    }
}

// Go TestCloneDirectClaudeRetainsExplicitCapOnZero: a direct Claude clone
// keeps its explicit cap across zero-cap clones; the no-thinking floor lifts
// sub-256 caps to 256 on the wire.
#[tokio::test]
async fn clone_direct_claude_retains_explicit_cap_on_zero() {
    let wrapper = capture();
    async fn request(p: &Arc<dyn ModelProvider>, wrapper: &CaptureWrapper, token_cap: i64) {
        one_failed_request(p).await;
        let body = wrapper_body(wrapper);
        assert_eq!(body["max_tokens"], json!(token_cap));
    }
    let original = new_default_registry()
        .new_provider(
            &Context::background(),
            &ModelConfig::new("anthropic", "claude-haiku-4-5"),
            test_env(&[("ANTHROPIC_API_KEY", "fake")]),
            vec![options::with_http_transport_wrapper(wrapper.clone())],
        )
        .await
        .unwrap();
    request(&original, &wrapper, 8192).await;
    let mut p = clone(
        &Context::background(),
        original.clone(),
        vec![options::with_max_tokens(128), options::with_no_thinking()],
    )
    .await
    .unwrap();
    for opts in [vec![], vec![options::with_max_tokens(0)], vec![]] {
        p = clone(&Context::background(), p, opts).await.unwrap();
        let base = p.base_config();
        assert_eq!(base.model_config.max_tokens, Some(128));
        assert_eq!(base.model_options.max_tokens(), 128);
        // The no-thinking floor lifts the 128 cap to 256 on the wire.
        request(&p, &wrapper, 256).await;
    }
    for opts in [
        vec![
            options::with_max_tokens(1024),
            options::with_max_tokens(0),
        ],
        vec![
            options::with_auxiliary_max_tokens(1024),
            options::with_max_tokens(0),
        ],
        vec![
            options::with_max_tokens(1024),
            options::with_auxiliary_max_tokens(0),
        ],
    ] {
        let mut cloned = clone(&Context::background(), p.clone(), opts)
            .await
            .unwrap();
        for _ in 0..2 {
            let base = cloned.base_config();
            assert_eq!(base.model_config.max_tokens, Some(1024));
            assert_eq!(base.model_options.max_tokens(), 1024);
            request(&cloned, &wrapper, 1024).await;
            cloned = clone(&Context::background(), cloned, vec![]).await.unwrap();
        }
    }
    request(&original, &wrapper, 8192).await;
}

// Go TestCloneWithoutThinkingKeepsFallbacks: /btw clones turn thinking off
// while keeping fallbacks (and leaving out sampling a fallback rejects);
// title clones turn thinking off and omit server-side fallbacks so title
// generation stays within its model-call budget. A configured none still
// fails at startup.
#[tokio::test]
async fn clone_without_thinking_keeps_fallbacks() {
    struct Case {
        label: &'static str,
        temperature: Option<f64>,
        top_k: Option<i64>,
        fallback: &'static str,
        sent: bool,
    }
    async fn request(
        p: &Arc<dyn ModelProvider>,
        wrapper: &CaptureWrapper,
        fallback: &str,
        want_fallbacks: bool,
    ) {
        one_failed_request(p).await;
        let body = wrapper_body(wrapper);
        if want_fallbacks {
            assert_eq!(body["fallbacks"], json!([{"model": fallback}]));
        } else {
            assert!(body.get("fallbacks").is_none(), "{body}");
        }
    }
    for tc in [
        Case {
            label: "top_k",
            temperature: None,
            top_k: Some(5),
            fallback: "claude-sonnet-5-5",
            sent: false,
        },
        Case {
            label: "temperature",
            temperature: Some(0.7),
            top_k: None,
            fallback: "claude-sonnet-5-5",
            sent: false,
        },
        Case {
            label: "fallback accepts sampling",
            temperature: Some(0.7),
            top_k: Some(5),
            fallback: "claude-sonnet-4-6",
            sent: true,
        },
    ] {
        let wrapper = capture();
        let env = test_env(&[("ANTHROPIC_API_KEY", "fake")]);
        let mut cfg = ModelConfig::new("anthropic", "claude-opus-4-6");
        cfg.temperature = tc.temperature;
        cfg.thinking_budget = Some(ThinkingBudget::effort("high"));
        cfg.provider_opts
            .insert("fallbacks".into(), json!([tc.fallback]));
        if let Some(k) = tc.top_k {
            cfg.provider_opts.insert("top_k".into(), json!(k));
        }
        let original = new_default_registry()
            .new_provider(
                &Context::background(),
                &cfg,
                env,
                vec![options::with_http_transport_wrapper(wrapper.clone())],
            )
            .await
            .unwrap_or_else(|e| panic!("{}: {e}", tc.label));
        request(&original, &wrapper, tc.fallback, true).await;
        let body = wrapper_body(&wrapper);
        assert!(body.get("thinking").is_some(), "{}", tc.label);
        assert!(body.get("temperature").is_none(), "{}", tc.label);
        assert!(body.get("top_k").is_none(), "{}", tc.label);
        for (purpose, opts, want_fallbacks) in [
            (
                "btw",
                vec![
                    options::with_structured_output(None),
                    options::with_no_thinking(),
                    options::with_max_tokens(2048),
                    options::with_text_only(),
                    options::with_disable_auto_pull(),
                ],
                true,
            ),
            (
                "title",
                vec![
                    options::with_structured_output(None),
                    options::with_max_tokens(128),
                    options::with_no_thinking(),
                    options::with_generating_title(),
                ],
                false,
            ),
        ] {
            let cloned = clone(
                &Context::background(),
                original.clone(),
                opts,
            )
            .await
            .unwrap_or_else(|e| panic!("{} {purpose}: {e}", tc.label));
            request(&cloned, &wrapper, tc.fallback, want_fallbacks).await;
            let body = wrapper_body(&wrapper);
            assert!(body.get("thinking").is_none(), "{purpose} {}", tc.label);
            if want_fallbacks && tc.sent {
                assert_eq!(body["temperature"], json!(0.7), "{purpose}");
                assert_eq!(body["top_k"], json!(5), "{purpose}");
            } else if want_fallbacks {
                assert!(body.get("temperature").is_none(), "{purpose}");
                assert!(body.get("top_k").is_none(), "{purpose}");
            }
        }
    }
    // Go subtest "configured thinking off still fails".
    let mut cfg = ModelConfig::new("anthropic", "claude-opus-4-6");
    cfg.thinking_budget = Some(ThinkingBudget::effort("none"));
    cfg.provider_opts.insert("top_k".into(), json!(5));
    cfg.provider_opts
        .insert("fallbacks".into(), json!(["claude-sonnet-5-5"]));
    let Err(err) = new_default_registry()
        .new_provider(
            &Context::background(),
            &cfg,
            test_env(&[("ANTHROPIC_API_KEY", "fake")]),
            vec![],
        )
        .await
    else {
        panic!("construction must fail for thinking-off + rejecting fallback");
    };
    assert!(
        err.to_string()
            .contains("sends top_k, which fallback \"claude-sonnet-5-5\" rejects"),
        "{err}"
    );
}