//! Ports of `client_test.go`, `serving_test.go` and `client_race_test.go`.
//!
//! # Documented deviations
//!
//! - Go's leaf stream can be `nil` and Go returns the leaf stream *alongside*
//!   an error (`return stream, err`). Rust's `Result<MessageStream>` can carry
//!   neither, so the error case drops the stream and the nil-stream case has
//!   no counterpart (a Rust leaf always produces a stream).
//! - Go reports the serving endpoint via a `contracts.ServingStream` type
//!   assertion on the returned stream, and a leaf stream may override it
//!   (`stream.(contracts.ServingStream)`). The Rust core has no such seam, so
//!   the router exposes [`RoutedStream::serving_model`] instead and the inner
//!   override case is skipped.
//! - Go's `MessageStream.Close()` propagates to the underlying stream; Rust
//!   streams simply complete, so close-propagation is not asserted.

use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use futures::future::BoxFuture;
use futures::StreamExt;
use ruagent_core::chat::{Message, MessageRole};
use ruagent_core::provider::{MessageStream, ModelId, Provider};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};
use serde_json::Value;

use crate::config::environment;
use crate::config::{CostConfig, ModelConfig, RoutingRule};
use crate::modelsdev::{self, Id};
use crate::provider::contracts::{Config, ModelProvider};
use crate::provider::options::{self, ModelOptions, Opt};

use super::*;

/// Go tests pass `nil` for the environment; Rust requires an `Arc`, so a
/// neutral empty provider stands in.
fn empty_env() -> Arc<dyn environment::Provider> {
    Arc::new(environment::MapEnvProvider::default())
}

/// Go `mockProvider`: a stub whose identity comes from the factory.
struct MockProvider {
    id: Id,
    config: Config,
}

impl MockProvider {
    fn new(id: Id) -> Self {
        Self {
            config: Config::new(
                ModelConfig::default(),
                ModelOptions::default(),
                empty_env(),
                "",
            ),
            id,
        }
    }
}

#[async_trait::async_trait]
impl Provider for MockProvider {
    fn id(&self) -> ModelId {
        self.id.clone()
    }

    async fn create_chat_completion_stream(
        &self,
        _ctx: &Context,
        _messages: &[Message],
        _tools: &[Tool],
    ) -> Result<MessageStream> {
        Ok(Box::pin(futures::stream::empty()))
    }
}

impl ModelProvider for MockProvider {
    fn base_config(&self) -> &Config {
        &self.config
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Go `mockProviderFactory`: resolves named references from the models map,
/// otherwise parses an inline `provider/model` spec.
fn mock_provider_factory() -> ProviderFactory {
    Arc::new(
        |_ctx: Context,
         model_spec: String,
         models: HashMap<String, ModelConfig>,
         _env: Arc<dyn environment::Provider>,
         _opts: Vec<Opt>| {
            Box::pin(async move {
                let id = match models.get(&model_spec) {
                    Some(cfg) => modelsdev::new_id(&cfg.provider, &cfg.model),
                    None => modelsdev::parse_id_or_zero(&model_spec),
                };
                Ok(Box::new(MockProvider::new(id)) as Box<dyn ModelProvider>)
            }) as BoxFuture<'static, Result<Box<dyn ModelProvider>>>
        },
    )
}

// Go TestNewClient.
#[tokio::test]
async fn test_new_client() {
    struct Case {
        name: &'static str,
        model_cfg: ModelConfig,
        models: HashMap<String, ModelConfig>,
        want_routes: usize,
        want_err: bool,
    }

    let cases = vec![
        Case {
            name: "valid config with routing rules",
            model_cfg: ModelConfig {
                provider: "openai".into(),
                model: "gpt-4o".into(),
                routing: vec![
                    RoutingRule {
                        model: "anthropic/claude-3-haiku".into(),
                        examples: vec!["hello".into(), "hi there".into()],
                    },
                    RoutingRule {
                        model: "anthropic/claude-sonnet-4-0".into(),
                        examples: vec!["explain the algorithm".into(), "debug this".into()],
                    },
                ],
                ..Default::default()
            },
            models: HashMap::new(),
            want_routes: 2,
            want_err: false,
        },
        Case {
            name: "routing with model references",
            model_cfg: ModelConfig {
                provider: "anthropic".into(),
                model: "claude-haiku-4-5".into(),
                routing: vec![
                    RoutingRule {
                        model: "fast".into(),
                        examples: vec!["hello".into()],
                    },
                    RoutingRule {
                        model: "capable".into(),
                        examples: vec!["explain".into()],
                    },
                ],
                ..Default::default()
            },
            models: HashMap::from([
                (
                    "fast".to_string(),
                    ModelConfig {
                        provider: "anthropic".into(),
                        model: "claude-haiku-4-5".into(),
                        ..Default::default()
                    },
                ),
                (
                    "capable".to_string(),
                    ModelConfig {
                        provider: "anthropic".into(),
                        model: "claude-sonnet-5-5".into(),
                        ..Default::default()
                    },
                ),
            ]),
            want_routes: 2,
            want_err: false,
        },
        Case {
            name: "route missing model",
            model_cfg: ModelConfig {
                provider: "openai".into(),
                model: "gpt-4o".into(),
                routing: vec![RoutingRule {
                    model: String::new(),
                    examples: vec!["hello".into()],
                }],
                ..Default::default()
            },
            models: HashMap::new(),
            want_routes: 0,
            want_err: true,
        },
        Case {
            name: "no routing rules",
            model_cfg: ModelConfig {
                provider: "openai".into(),
                model: "gpt-4o".into(),
                routing: vec![],
                ..Default::default()
            },
            models: HashMap::new(),
            want_routes: 0,
            want_err: true,
        },
    ];

    for case in cases {
        let result = new_client(
            &Context::background(),
            case.model_cfg,
            case.models,
            empty_env(),
            mock_provider_factory(),
            vec![],
        )
        .await;
        if case.want_err {
            assert!(result.is_err(), "{}", case.name);
            continue;
        }
        let client = result.unwrap_or_else(|e| panic!("{}: {e}", case.name));
        assert_eq!(case.want_routes, client.routes.len(), "{}", case.name);
        assert!(
            client.fallback.is_some(),
            "{}: fallback should always be set",
            case.name
        );
    }
}

// Go TestClient_SelectProvider.
#[tokio::test]
async fn test_client_select_provider() {
    let cfg = ModelConfig {
        provider: "openai".into(),
        model: "gpt-4o".into(),
        routing: vec![
            RoutingRule {
                model: "anthropic/claude-3-haiku".into(),
                examples: vec![
                    "hello how are you".into(),
                    "hi there friend".into(),
                    "good morning".into(),
                ],
            },
            RoutingRule {
                model: "anthropic/claude-sonnet-4-0".into(),
                examples: vec![
                    "explain the algorithm in detail".into(),
                    "debug this code".into(),
                ],
            },
        ],
        ..Default::default()
    };

    let client = new_client(
        &Context::background(),
        cfg,
        HashMap::new(),
        empty_env(),
        mock_provider_factory(),
        vec![],
    )
    .await
    .unwrap();

    for (message, expected_model) in [
        ("hello there", "anthropic/claude-3-haiku"),
        (
            "can you explain this algorithm to me",
            "anthropic/claude-sonnet-4-0",
        ),
        ("debug this code please", "anthropic/claude-sonnet-4-0"),
        ("what is the weather forecast for tomorrow", "openai/gpt-4o"),
    ] {
        let messages = [Message {
            role: MessageRole::User,
            content: message.into(),
            ..Default::default()
        }];
        let (provider, _) = client.select_provider(&messages);
        let provider = provider.expect("provider");
        assert_eq!(expected_model, provider.id().to_string(), "{message}");
    }
}

// Go TestGetLastUserMessage.
#[test]
fn test_get_last_user_message() {
    let user = |content: &str| Message {
        role: MessageRole::User,
        content: content.into(),
        ..Default::default()
    };
    let assistant = |content: &str| Message {
        role: MessageRole::Assistant,
        content: content.into(),
        ..Default::default()
    };

    for (messages, expected) in [
        (vec![], ""),
        (vec![user("Hello")], "Hello"),
        (
            vec![user("First"), assistant("Response"), user("Second")],
            "Second",
        ),
        (vec![assistant("Hello")], ""),
    ] {
        assert_eq!(expected, get_last_user_message(&messages));
    }
}

// Go TestMatcher (client_test.go variant).
#[test]
fn test_matcher() {
    let mut m = Matcher::new();
    m.add(0, "hello world");
    m.add(1, "debug the algorithm");

    let (route, ok) = m.best_route("hello");
    assert!(ok);
    assert_eq!(0, route);

    let (route, ok) = m.best_route("algorithm");
    assert!(ok);
    assert_eq!(1, route);

    let (_, ok) = m.best_route("completely unrelated tokens");
    assert!(!ok);
}

// Go TestClient_ID.
#[tokio::test]
async fn test_client_id() {
    let cfg = ModelConfig {
        provider: "openai".into(),
        model: "gpt-4o".into(),
        routing: vec![RoutingRule {
            model: "anthropic/claude-3-haiku".into(),
            examples: vec!["hello".into()],
        }],
        ..Default::default()
    };

    let client = new_client(
        &Context::background(),
        cfg,
        HashMap::new(),
        empty_env(),
        mock_provider_factory(),
        vec![],
    )
    .await
    .unwrap();

    assert_eq!("openai/gpt-4o", client.id().to_string());
}

// Go TestClient_DefaultProvider.
#[tokio::test]
async fn test_client_default_provider() {
    let cfg = ModelConfig {
        provider: "openai".into(),
        model: "gpt-4o".into(),
        routing: vec![RoutingRule {
            model: "anthropic/claude-3-haiku".into(),
            examples: vec!["hello".into()],
        }],
        ..Default::default()
    };

    let client = new_client(
        &Context::background(),
        cfg,
        HashMap::new(),
        empty_env(),
        mock_provider_factory(),
        vec![],
    )
    .await
    .unwrap();

    let (provider, _) = client.select_provider(&[]);
    assert_eq!("openai/gpt-4o", provider.unwrap().id().to_string());
}

// Go TestClient_CreateChatCompletionStream_NilProvider.
#[tokio::test]
async fn test_client_create_chat_completion_stream_nil_provider() {
    let client = Client {
        config: Config::new(
            ModelConfig::default(),
            ModelOptions::default(),
            empty_env(),
            "",
        ),
        routes: Vec::new(),
        fallback: None,
        matcher: Matcher::new(),
    };

    let messages = [Message {
        role: MessageRole::User,
        content: "hello".into(),
        ..Default::default()
    }];
    let err = client
        .create_routed_stream(&Context::background(), &messages, &[])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no provider available"));
}

// Go TestClient_EnvStoredInBaseConfig.
#[tokio::test]
async fn test_client_env_stored_in_base_config() {
    let models = HashMap::from([
        (
            "fast".to_string(),
            ModelConfig {
                provider: "anthropic".into(),
                model: "claude-haiku-4-5".into(),
                ..Default::default()
            },
        ),
        (
            "capable".to_string(),
            ModelConfig {
                provider: "anthropic".into(),
                model: "claude-sonnet-5-5".into(),
                ..Default::default()
            },
        ),
    ]);

    let cfg = ModelConfig {
        provider: "anthropic".into(),
        model: "claude-haiku-4-5".into(),
        routing: vec![
            RoutingRule {
                model: "fast".into(),
                examples: vec!["hello".into(), "hi".into()],
            },
            RoutingRule {
                model: "capable".into(),
                examples: vec!["explain".into(), "analyze".into()],
            },
        ],
        ..Default::default()
    };

    let mock_env = empty_env();
    let client = new_client(
        &Context::background(),
        cfg,
        models,
        mock_env.clone(),
        mock_provider_factory(),
        vec![],
    )
    .await
    .unwrap();

    let base_config = client.base_config();
    assert!(Arc::ptr_eq(&base_config.env, &mock_env));
}

// --- serving_test.go ---

/// Shared leaf state so tests can inspect the leaf after routing and assert
/// the router never mutates the leaf's config.
struct LeafState {
    config: Config,
    fail: bool,
}

/// Go `servingProvider`: a leaf whose config and failure mode the test
/// controls; its stream completes immediately.
struct ServingProvider {
    state: Arc<LeafState>,
}

#[async_trait::async_trait]
impl Provider for ServingProvider {
    fn id(&self) -> ModelId {
        ModelId::new(
            self.state.config.model_config.provider.clone(),
            self.state.config.model_config.model.clone(),
        )
    }

    async fn create_chat_completion_stream(
        &self,
        _ctx: &Context,
        _messages: &[Message],
        _tools: &[Tool],
    ) -> Result<MessageStream> {
        if self.state.fail {
            return Err(Error::Provider("failed".into()));
        }
        Ok(Box::pin(futures::stream::empty()))
    }
}

impl ModelProvider for ServingProvider {
    fn base_config(&self) -> &Config {
        &self.state.config
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Go's serving-test factory: every spec resolves to the same leaf.
fn serving_factory(state: Arc<LeafState>) -> ProviderFactory {
    Arc::new(
        move |ctx: Context,
              _model_spec: String,
              _models: HashMap<String, ModelConfig>,
              env: Arc<dyn environment::Provider>,
              _opts: Vec<Opt>| {
            let state = state.clone();
            Box::pin(async move {
                let _ = (ctx, env);
                Ok(Box::new(ServingProvider { state }) as Box<dyn ModelProvider>)
            }) as BoxFuture<'static, Result<Box<dyn ModelProvider>>>
        },
    )
}

// Go TestServingModel. The "inner serving stream" case is skipped: the Rust
// core has no ServingStream seam for a leaf to override through (module docs).
// The "nil stream" case is skipped: Rust's MessageStream cannot be nil.
#[tokio::test]
async fn test_serving_model() {
    struct Case {
        name: &'static str,
        matched: bool,
        leaf_cost: Option<CostConfig>,
        leaf_url: String,
        err: bool,
    }

    let cases = vec![
        Case {
            name: "matched leaf",
            matched: true,
            leaf_cost: None,
            leaf_url: String::new(),
            err: false,
        },
        Case {
            name: "no match",
            matched: false,
            leaf_cost: None,
            leaf_url: String::new(),
            err: false,
        },
        Case {
            name: "no match preserves leaf overrides",
            matched: false,
            leaf_cost: Some(CostConfig {
                input: 2.0,
                ..Default::default()
            }),
            leaf_url: "https://leaf.example/v1".into(),
            err: false,
        },
        Case {
            name: "error",
            matched: true,
            leaf_cost: None,
            leaf_url: String::new(),
            err: true,
        },
    ];

    for case in cases {
        let router_config = ModelConfig {
            provider: "openai".into(),
            model: "router".into(),
            display_model: "display-router".into(),
            base_url: "https://router.example/v1".into(),
            cost: Some(CostConfig {
                input: 99.0,
                ..Default::default()
            }),
            routing: vec![RoutingRule {
                model: "leaf".into(),
                examples: vec!["poetry".into()],
            }],
            ..Default::default()
        };

        let leaf_config = Config::new(
            ModelConfig {
                provider: "anthropic".into(),
                model: "leaf".into(),
                cost: case.leaf_cost.clone(),
                base_url: case.leaf_url.clone(),
                provider_opts: BTreeMap::from([(
                    "service_tier".to_string(),
                    Value::from("default"),
                )]),
                ..Default::default()
            },
            ModelOptions::default(),
            empty_env(),
            "https://api.openai.com/v1",
        );

        let state = Arc::new(LeafState {
            config: leaf_config.clone(),
            fail: case.err,
        });
        let client = new_client(
            &Context::background(),
            router_config,
            HashMap::new(),
            empty_env(),
            serving_factory(state.clone()),
            vec![],
        )
        .await
        .unwrap_or_else(|e| panic!("{}: {e}", case.name));

        let prompt = if case.matched { "poetry" } else { "unrelated" };
        let messages = [Message {
            role: MessageRole::User,
            content: prompt.into(),
            ..Default::default()
        }];

        if case.err {
            // Go also returns the leaf's stream alongside the error; Rust's
            // Result cannot carry both, so the stream is dropped.
            let err = client
                .create_routed_stream(&Context::background(), &messages, &[])
                .await
                .unwrap_err();
            assert!(err.to_string().contains("failed"), "{}", case.name);
            continue;
        }

        let stream = client
            .create_routed_stream(&Context::background(), &messages, &[])
            .await
            .unwrap_or_else(|e| panic!("{}: {e}", case.name));
        let serving = stream.serving_model();

        if case.matched {
            assert_eq!(
                ModelId::new("anthropic", "leaf"),
                serving.id,
                "{}",
                case.name
            );
            assert_eq!(
                leaf_config.model_config, serving.config.model_config,
                "{}",
                case.name
            );
            assert_eq!(
                "https://api.openai.com/v1", serving.config.base_url,
                "{}",
                case.name
            );
        } else {
            // Go `client.ID()` prefers the display model name.
            assert_eq!(
                ModelId::new("openai", "display-router"),
                serving.id,
                "{}",
                case.name
            );
            assert_eq!(
                "https://api.openai.com/v1", serving.config.base_url,
                "{}",
                case.name
            );
            assert!(
                serving.config.model_config.routing.is_empty(),
                "{}",
                case.name
            );
            assert_eq!(
                leaf_config.model_config.provider_opts, serving.config.model_config.provider_opts,
                "{}",
                case.name
            );
            let want_cost = case.leaf_cost.clone().unwrap_or(CostConfig {
                input: 99.0,
                ..Default::default()
            });
            assert_eq!(
                Some(want_cost),
                serving.config.model_config.cost,
                "{}",
                case.name
            );
            let want_url = if case.leaf_url.is_empty() {
                "https://router.example/v1"
            } else {
                case.leaf_url.as_str()
            };
            assert_eq!(
                want_url, serving.config.model_config.base_url,
                "{}",
                case.name
            );
        }

        // The stream completes (Go: Recv -> io.EOF, then Close propagates;
        // Rust streams simply end).
        let mut pinned = Box::pin(stream);
        assert!(pinned.next().await.is_none(), "{}", case.name);

        // Metadata never mutates the leaf's config.
        assert_eq!(
            case.leaf_cost, state.config.model_config.cost,
            "{}: metadata does not mutate leaf config",
            case.name
        );
        assert_eq!(
            case.leaf_url, state.config.model_config.base_url,
            "{}",
            case.name
        );
    }
}

// Go TestServingModel_ConcurrentRoutes: one router serves every conversation
// of a team load; each stream must report its own route.
#[tokio::test(flavor = "multi_thread")]
async fn test_serving_model_concurrent_routes() {
    let cfg = ModelConfig {
        provider: "openai".into(),
        model: "gpt-4o".into(),
        routing: vec![RoutingRule {
            model: "anthropic/claude-3-haiku".into(),
            examples: vec!["hello".into(), "hi there".into()],
        }],
        ..Default::default()
    };

    let client = Arc::new(
        new_client(
            &Context::background(),
            cfg,
            HashMap::new(),
            empty_env(),
            mock_provider_factory(),
            vec![],
        )
        .await
        .unwrap(),
    );
    let route_id = client.routes[0].id();
    let client_id = client.id();

    let mut tasks = Vec::new();
    for _ in 0..100 {
        let client = client.clone();
        let route_id = route_id.clone();
        let client_id = client_id.clone();
        tasks.push(tokio::spawn(async move {
            for prompt in ["hello", "unrelated"] {
                let messages = [Message {
                    role: MessageRole::User,
                    content: prompt.into(),
                    ..Default::default()
                }];
                let stream = client
                    .create_routed_stream(&Context::background(), &messages, &[])
                    .await
                    .unwrap();
                let want = if prompt == "hello" {
                    route_id.clone()
                } else {
                    client_id.clone()
                };
                assert_eq!(want, stream.serving_model().id);
            }
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
}

// Edge path with no Go counterpart: ordinary (non-auxiliary) max_tokens opts
// stay local to the router, while the effective auxiliary cap propagates to
// routes (Go NewClient routeOpts logic).
#[tokio::test]
async fn test_new_client_propagates_auxiliary_max_tokens() {
    let cfg = ModelConfig {
        provider: "openai".into(),
        model: "gpt-4o".into(),
        routing: vec![RoutingRule {
            model: "anthropic/claude-3-haiku".into(),
            examples: vec!["hello".into()],
        }],
        ..Default::default()
    };

    // An opt-setting probe factory records the max_tokens each child sees.
    let seen: Arc<std::sync::Mutex<Vec<i64>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_probe = seen.clone();
    let factory: ProviderFactory = Arc::new(
        move |ctx: Context,
              model_spec: String,
              models: HashMap<String, ModelConfig>,
              env: Arc<dyn environment::Provider>,
              opts: Vec<Opt>| {
            let seen = seen_probe.clone();
            Box::pin(async move {
                let effective = options::apply(&opts);
                seen.lock().unwrap().push(effective.max_tokens());
                let _ = (ctx, env);
                let id = match models.get(&model_spec) {
                    Some(cfg) => modelsdev::new_id(&cfg.provider, &cfg.model),
                    None => modelsdev::parse_id_or_zero(&model_spec),
                };
                Ok(Box::new(MockProvider::new(id)) as Box<dyn ModelProvider>)
            }) as BoxFuture<'static, Result<Box<dyn ModelProvider>>>
        },
    );

    let _ = new_client(
        &Context::background(),
        cfg,
        HashMap::new(),
        empty_env(),
        factory,
        vec![options::with_max_tokens(4096)],
    )
    .await
    .unwrap();

    // with_max_tokens is filtered out for children (not inheritable), so no
    // child sees a max_tokens; only an inheritable auxiliary cap would pass.
    let observed = seen.lock().unwrap().clone();
    assert_eq!(2, observed.len());
    assert!(observed.iter().all(|&mt| mt == 0));
}
