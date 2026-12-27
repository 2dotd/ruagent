//! Ports of `pkg/model/provider/clone_matrix_test.go`.
//!
//! Deviations from Go:
//! - `TestCloneRejectsUncopyableConfigWithoutPanic` is skipped: Go's
//!   `ErrUncopyableConfig` has no Rust counterpart (owned `ModelConfig` /
//!   `ModelOptions` clones are deep and infallible; closures, channels and
//!   reference cycles cannot live in `serde_json::Value` at all). See the
//!   clone module header.
//! - `TestCloneCopiesYAMLAndHiddenFields`'s reflection leg (every
//!   `json:"-"` field survives the copy) has no Rust counterpart; the
//!   serde-skip behaviour of `name`/`display_model` is asserted in
//!   `config.rs` (`model_config_json_tags`). The YAML copy legs are ported.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::Arc;

use super::clone;
use super::merge_clone_options;
use crate::config::environment::{self, MapEnvProvider};
use crate::config::{
    ModelConfig, ModelConfigExt, ProviderConfig, Providers, RoutingRule, StructuredOutput,
    ThinkingBudget,
};
use crate::provider::contracts::Config;
use crate::provider::openai::client::tests::CHAT_SSE;
use crate::provider::options::{self, ModelOptions};
use crate::provider::providers::new_default_registry;
use futures::StreamExt;
use ruagent_core::chat::Message;
use ruagent_core::provider::MessageStream;
use ruagent_core::Context;
use serde_json::{json, Value};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn sse_template() -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(CHAT_SSE.to_owned())
}

async fn mock_server() -> MockServer {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse_template())
        .mount(&srv)
        .await;
    srv
}

fn test_env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new(pairs.iter().map(|(k, v)| (*k, *v))))
}

async fn last_body(srv: &MockServer) -> Value {
    let reqs = srv.received_requests().await.unwrap();
    serde_json::from_slice(&reqs.last().unwrap().body).unwrap()
}

/// Go `drainStream`.
async fn drain(mut stream: MessageStream) {
    while let Some(item) = stream.next().await {
        item.expect("stream item must be Ok");
    }
}

fn so(name: &str, minimum: Value) -> StructuredOutput {
    let schema: BTreeMap<String, Value> = [
        ("type".to_string(), json!("object")),
        (
            "properties".to_string(),
            json!({"count": {"type": "integer", "minimum": minimum}}),
        ),
    ]
    .into_iter()
    .collect();
    StructuredOutput {
        name: name.to_string(),
        schema,
        ..Default::default()
    }
}

// Go TestCloneOptionMatrixOnWire: five construction shapes (literal,
// environment, inherited, custom, routed) all converge on the same wire
// behaviour after two chained clones.
#[tokio::test]
async fn clone_option_matrix_on_wire() {
    for shape in ["literal", "environment", "inherited", "custom", "routed"] {
        let srv = mock_server().await;
        let uri = srv.uri();
        let env = test_env(&[
            ("OPENAI_API_KEY", "secret"),
            ("CUSTOM_TOKEN", "secret"),
            ("ENDPOINT", &uri),
            ("MODEL", "gpt-5.6"),
        ]);
        let mut cfg = ModelConfig::new("openai", "gpt-5.6");
        cfg.base_url = uri.clone();
        cfg.thinking_budget = Some(ThinkingBudget::effort("high"));
        cfg.provider_opts
            .insert("api_type".into(), json!("openai_chatcompletions"));
        let mut providers = Providers::new();
        let mut models = HashMap::new();
        match shape {
            "environment" => {
                cfg.base_url = "${ENDPOINT}".into();
                cfg.model = "${MODEL}".into();
            }
            "inherited" | "custom" | "routed" => {
                cfg.provider = "custom".into();
                cfg.base_url = String::new();
                cfg.provider_opts.clear();
                cfg.thinking_budget = None;
                providers.insert(
                    "custom".into(),
                    ProviderConfig {
                        provider: "openai".into(),
                        base_url: uri.clone(),
                        token_key: "CUSTOM_TOKEN".into(),
                        api_type: "openai_chatcompletions".into(),
                        thinking_budget: Some(ThinkingBudget::effort("high")),
                        ..Default::default()
                    },
                );
                if shape == "routed" {
                    models.insert("target".into(), ModelConfig::new("custom", "gpt-5.6"));
                    cfg.routing.push(RoutingRule {
                        model: "target".into(),
                        examples: vec!["hello".into()],
                    });
                }
            }
            _ => {}
        }
        let original = new_default_registry()
            .new_with_models(
                &Context::background(),
                &cfg,
                Some(&models),
                env,
                vec![
                    options::with_providers(providers),
                    options::with_structured_output(Some(so("test", json!(1)))),
                    options::with_gateway("https://must-bypass.example"),
                ],
            )
            .await
            .unwrap_or_else(|e| panic!("{shape}: {e}"));
        let cloned = clone(
            &Context::background(),
            original,
            vec![
                options::with_no_thinking(),
                options::with_max_tokens(128),
                options::with_structured_output(None),
            ],
        )
        .await
        .unwrap_or_else(|e| panic!("{shape}: {e}"));
        let cloned = clone(
            &Context::background(),
            cloned,
            vec![options::with_generating_title()],
        )
        .await
        .unwrap_or_else(|e| panic!("{shape}: {e}"));
        let stream = cloned
            .create_chat_completion_stream(&Context::background(), &[Message::user("hello")], &[])
            .await
            .unwrap_or_else(|e| panic!("{shape}: {e}"));
        drain(stream).await;
        let payload = last_body(&srv).await;
        assert_eq!(payload["reasoning_effort"], json!("none"), "{shape}");
        assert!(payload.get("response_format").is_none(), "{shape}");
        assert_eq!(
            payload["max_completion_tokens"],
            json!(256),
            "{shape}: no-thinking floor"
        );
        let cfg_clone = cloned.base_config();
        assert!(cfg_clone.model_options.no_thinking(), "{shape}");
        assert!(
            cfg_clone.model_options.structured_output().is_none(),
            "{shape}"
        );
        if matches!(shape, "inherited" | "custom" | "routed") {
            assert!(
                cfg_clone
                    .model_options
                    .providers()
                    .is_some_and(|p| !p.is_empty()),
                "{shape}"
            );
        }
    }
}

// Go TestCloneCopiesYAMLAndHiddenFields: the YAML-declared fields and the
// serde-skipped identity fields survive mergeCloneOptions.
#[test]
fn clone_copies_yaml_and_hidden_fields() {
    let yaml = r#"provider: test
model: base
max_tokens: 1024
track_usage: false
parallel_tool_calls: false
provider_opts:
  extra_body:
    chat_template_kwargs:
      enable_thinking: false
  strict_tools: [one, two]
"#;
    // Go `yaml.Unmarshal` into latest.ModelConfig: the config crate's strict
    // decoder is its counterpart. Go's decode ignores unknown keys, the
    // strict one rejects them; this document has none, so both decode it
    // identically.
    let mut cfg: ModelConfig = ruagent_config::strict::from_slice(yaml.as_bytes()).unwrap();
    cfg.name = "named".into();
    cfg.display_model = "display".into();
    let (copied, _) = merge_clone_options(
        &Config::new(
            cfg.clone(),
            ModelOptions::default(),
            Arc::new(MapEnvProvider::default()),
            "",
        ),
        &[],
    );
    assert_eq!(copied.name, "named");
    assert_eq!(copied.display_model, "display");
    assert_eq!(copied.track_usage, Some(false));
    assert_eq!(copied.parallel_tool_calls, Some(false));
    assert_eq!(copied.max_tokens, Some(1024));
    assert_eq!(copied.provider_opts["strict_tools"], json!(["one", "two"]));
    assert_eq!(
        copied.provider_opts["extra_body"]["chat_template_kwargs"]["enable_thinking"],
        json!(false)
    );
}

// Go TestClonePreservesStructuredOutputOnWire: the schema survives a clone
// and reaches the wire.
#[tokio::test]
async fn clone_preserves_structured_output_on_wire() {
    let srv = mock_server().await;
    let mut cfg = ModelConfig::new("openai", "gpt-4o");
    cfg.base_url = srv.uri();
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    let original = new_default_registry()
        .new_provider(
            &Context::background(),
            &cfg,
            test_env(&[("OPENAI_API_KEY", "secret")]),
            vec![options::with_structured_output(Some(so(
                "counter",
                json!(1),
            )))],
        )
        .await
        .unwrap();
    let cloned = clone(
        &Context::background(),
        original,
        vec![options::with_max_tokens(512)],
    )
    .await
    .unwrap();
    let stream = cloned
        .create_chat_completion_stream(&Context::background(), &[Message::user("hello")], &[])
        .await
        .unwrap();
    drain(stream).await;
    let payload = last_body(&srv).await;
    let format = &payload["response_format"]["json_schema"];
    assert_eq!(format["name"], json!("counter"));
    assert_eq!(format["schema"]["properties"]["count"]["minimum"], json!(1),);
}

// Go TestCloneConfiguredOpenAIThinkingOffOnWire: for o3 the wire always
// carries reasoning_effort "low"; for gpt-4o it never carries
// reasoning_effort — across literal/custom/routed shapes, configured "none"
// and configured-zero budgets, and three chained clones.
#[tokio::test]
async fn clone_configured_openai_thinking_off_on_wire() {
    for model in ["o3", "gpt-4o"] {
        for shape in ["literal", "custom", "routed"] {
            for (label, budget) in [
                ("none", Some(ThinkingBudget::effort("none"))),
                ("zero", Some(ThinkingBudget::default())),
            ] {
                let tag = format!("{model}/{shape}/{label}");
                let srv = mock_server().await;
                let uri = srv.uri();
                let mut cfg = ModelConfig::new("openai", model);
                cfg.base_url = uri.clone();
                cfg.thinking_budget = budget.clone();
                cfg.provider_opts
                    .insert("api_type".into(), json!("openai_chatcompletions"));
                let mut providers = Providers::new();
                providers.insert(
                    "openai".into(),
                    ProviderConfig {
                        thinking_budget: Some(ThinkingBudget::effort("high")),
                        ..Default::default()
                    },
                );
                let mut models = HashMap::new();
                if shape != "literal" {
                    cfg.provider = "custom".into();
                    cfg.base_url = String::new();
                    providers.insert(
                        "custom".into(),
                        ProviderConfig {
                            base_url: uri.clone(),
                            token_key: "OPENAI_API_KEY".into(),
                            api_type: "openai_chatcompletions".into(),
                            thinking_budget: Some(ThinkingBudget::effort("high")),
                            ..Default::default()
                        },
                    );
                }
                if shape == "routed" {
                    models.insert("target".into(), cfg.clone());
                    cfg.routing.push(RoutingRule {
                        model: "target".into(),
                        examples: vec!["hello".into()],
                    });
                }
                let mut p = new_default_registry()
                    .new_with_models(
                        &Context::background(),
                        &cfg,
                        Some(&models),
                        test_env(&[("OPENAI_API_KEY", "fake")]),
                        vec![options::with_providers(providers)],
                    )
                    .await
                    .unwrap_or_else(|e| panic!("{tag}: {e}"));
                for _ in 0..3 {
                    let stream = p
                        .create_chat_completion_stream(
                            &Context::background(),
                            &[Message::user("hello")],
                            &[],
                        )
                        .await
                        .unwrap_or_else(|e| panic!("{tag}: {e}"));
                    drain(stream).await;
                    let payload = last_body(&srv).await;
                    if model == "o3" {
                        assert_eq!(payload["reasoning_effort"], json!("low"), "{tag}");
                    } else {
                        assert!(
                            payload.get("reasoning_effort").is_none(),
                            "{tag}: {payload}"
                        );
                    }
                    p = clone(
                        &Context::background(),
                        p,
                        vec![
                            options::with_compacting(),
                            options::with_structured_output(None),
                            options::with_max_tokens(8192),
                        ],
                    )
                    .await
                    .unwrap_or_else(|e| panic!("{tag}: {e}"));
                }
            }
        }
    }
}

// Go TestCloneNumericPrecisionOnWire: 64-bit integers survive clones and
// reach the wire exactly (serde_json numbers are i64/u64, no float64 hop).
#[tokio::test]
async fn clone_numeric_precision_on_wire() {
    let srv = mock_server().await;
    let mut cfg = ModelConfig::new("openai", "gpt-4o");
    cfg.base_url = srv.uri();
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    cfg.provider_opts.insert(
        "extra_body".into(),
        json!({"exact_limit": 9007199254740993i64}),
    );
    let mut original = new_default_registry()
        .new_provider(
            &Context::background(),
            &cfg,
            test_env(&[("OPENAI_API_KEY", "secret")]),
            vec![options::with_structured_output(Some(so(
                "counter",
                json!(9007199254740993i64),
            )))],
        )
        .await
        .unwrap();
    for _ in 0..3 {
        original = clone(&Context::background(), original, vec![])
            .await
            .unwrap();
        let stream = original
            .create_chat_completion_stream(&Context::background(), &[Message::user("hello")], &[])
            .await
            .unwrap();
        drain(stream).await;
        let payload = last_body(&srv).await;
        assert_eq!(payload["exact_limit"], json!(9007199254740993i64));
        assert_eq!(
            payload["response_format"]["json_schema"]["schema"]["properties"]["count"]["minimum"],
            json!(9007199254740993i64),
        );
    }
}

// Go TestCloneRoutedTokenCapsPreserveConstructionDefaults: routed children
// keep their construction-time caps; clone caps constrain children subject
// to provider floors, last non-zero cap wins, zero retains the latest
// explicit cap.
#[tokio::test]
async fn clone_routed_token_caps_preserve_construction_defaults() {
    let srv = mock_server().await;
    let uri = srv.uri();
    let mut cfg = ModelConfig::new("custom", "gpt-4o");
    cfg.max_tokens = Some(4096);
    cfg.routing.push(RoutingRule {
        model: "target".into(),
        examples: vec!["hello".into()],
    });
    let mut target = ModelConfig::new("custom", "gpt-5.6");
    target.max_tokens = Some(8192);
    let mut models = HashMap::new();
    models.insert("target".into(), target);
    let mut custom = Providers::new();
    custom.insert(
        "custom".into(),
        ProviderConfig {
            base_url: uri,
            token_key: "KEY".into(),
            api_type: "openai_chatcompletions".into(),
            max_tokens: Some(16384),
            ..Default::default()
        },
    );
    let env = test_env(&[("KEY", "fake")]);
    let registry = new_default_registry();
    let original = registry
        .new_with_models(
            &Context::background(),
            &cfg,
            Some(&models),
            env.clone(),
            vec![
                options::with_max_tokens(4096),
                options::with_providers(custom),
            ],
        )
        .await
        .unwrap();

    async fn request(
        p: &Arc<dyn crate::provider::contracts::ModelProvider>,
        srv: &MockServer,
        token_cap: i64,
    ) {
        for message in ["hello", "unrelated"] {
            let stream = p
                .create_chat_completion_stream(
                    &Context::background(),
                    &[Message::user(message)],
                    &[],
                )
                .await
                .unwrap();
            drain(stream).await;
            let payload = last_body(srv).await;
            let hello = message == "hello";
            let want_model = if hello { "gpt-5.6" } else { "gpt-4o" };
            let mut want_cap = token_cap;
            if token_cap == 0 {
                want_cap = if hello { 8192 } else { 16384 };
            } else if hello && token_cap < 256 {
                want_cap = 256;
            }
            assert_eq!(payload["model"], json!(want_model), "{message}");
            let field = if hello {
                "max_completion_tokens"
            } else {
                "max_tokens"
            };
            assert_eq!(
                payload[field],
                json!(want_cap),
                "{message}: cap {token_cap}"
            );
        }
    }

    request(&original, &srv, 0).await;
    for (tc_opts, token_cap, inheritable) in [
        (
            vec![
                options::with_auxiliary_max_tokens(128),
                options::with_max_tokens(64),
            ],
            64i64,
            false,
        ),
        (
            vec![
                options::with_max_tokens(64),
                options::with_auxiliary_max_tokens(128),
            ],
            128i64,
            true,
        ),
    ] {
        let mut opts = options::from_model_options(&original.base_config().model_options);
        opts.extend(tc_opts);
        opts.push(options::with_no_thinking());
        let p = registry
            .new_with_models(
                &Context::background(),
                &cfg,
                Some(&models),
                env.clone(),
                opts,
            )
            .await
            .unwrap();
        let base_opts = p.base_config().model_options.clone();
        assert_eq!(base_opts.max_tokens(), token_cap);
        assert_eq!(base_opts.max_tokens_inheritable(), inheritable);
        let wire_cap = if inheritable { token_cap } else { 0 };
        request(&p, &srv, wire_cap).await;
    }

    let plain = clone(&Context::background(), original.clone(), vec![])
        .await
        .unwrap();
    request(&plain, &srv, 0).await;
    let plain = clone(
        &Context::background(),
        original.clone(),
        vec![
            options::with_no_thinking(),
            options::with_generating_title(),
        ],
    )
    .await
    .unwrap();
    request(&plain, &srv, 0).await;
    for extra in [
        vec![options::with_max_tokens(128)],
        vec![
            options::with_auxiliary_max_tokens(1024),
            options::with_max_tokens(128),
        ],
        vec![
            options::with_max_tokens(1024),
            options::with_auxiliary_max_tokens(128),
        ],
    ] {
        let mut opts = extra;
        opts.push(options::with_no_thinking());
        let cloned = clone(&Context::background(), original.clone(), opts)
            .await
            .unwrap();
        request(&cloned, &srv, 128).await;
        let cloned = clone(
            &Context::background(),
            cloned,
            vec![options::with_max_tokens(0)],
        )
        .await
        .unwrap();
        request(&cloned, &srv, 128).await;
    }
    request(&original, &srv, 0).await;
}
