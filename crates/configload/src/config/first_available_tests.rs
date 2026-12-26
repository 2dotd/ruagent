//! Port of `pkg/config/first_available_test.go` (all 21 test funcs except
//! `TestValidateFirstAvailable`, already ported 1:1 as
//! `model_config_validate_first_available` in crates/config), plus the
//! `ResolveFirstAvailableModels_*` halves of `compaction_test.go` (2) and
//! `title_test.go` (5) — 28 funcs, subtests as table iterations with
//! name-tagged assertions. Go's struct-literal configs stay struct literals
//! (they bypass `Config::validate` exactly like the Go tests); because
//! `latest::Config` carries a crate-private bookkeeping field, each config is
//! assembled on `Config::default()` instead of functional-record update.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_config::latest::{
    Agents, AgentConfig, OutputCapabilitiesConfig, ProviderConfig, RoutingRule,
};
use ruagent_platform::environment::{
    new_chain, ChatGPTLoginProvider, ChatGPTTokenSource, MapEnvProvider, NoEnvProvider,
    RequiredEnvError, CHATGPT_TOKEN_ENV_VAR, SECRETS_DOCS_URL,
};

use super::*;
use crate::config::gather::gather_missing_env_vars;
use crate::testutil::GLOBAL;

fn ctx() -> Context {
    Context::background()
}

fn map<V>(pairs: impl IntoIterator<Item = (&'static str, V)>) -> BTreeMap<String, V> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn no_env() -> DynProvider {
    Arc::new(NoEnvProvider::new())
}

fn env(pairs: &[(&str, &str)]) -> DynProvider {
    Arc::new(MapEnvProvider::new(pairs.iter().copied()))
}

// ---- first_available_test.go

#[tokio::test]
async fn test_resolve_first_available_models_selects_first_with_credentials() {
    let mut cfg = latest::Config::default();
    cfg.models = map([(
        "smart",
        ModelConfig {
            first_available: Some(vec![
                "anthropic/claude-sonnet-4-6".to_string(),
                "openai/gpt-5".to_string(),
                "dmr/ai/qwen3".to_string(),
            ]),
            ..Default::default()
        },
    )]);

    let env = env(&[("OPENAI_API_KEY", "test-key")]);

    resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[]).await.unwrap();

    let got = &cfg.models["smart"];
    assert_eq!(got.provider, "openai");
    assert_eq!(got.model, "gpt-5");
    assert!(got.first_available.is_none());
}

#[tokio::test]
async fn test_resolve_first_available_models_preserves_selector_description() {
    let mut cfg = latest::Config::default();
    cfg.models = map([(
        "smart",
        ModelConfig {
            description: "Best available reasoning model.".to_string(),
            first_available: Some(vec!["openai/gpt-5".to_string(), "dmr/ai/qwen3".to_string()]),
            ..Default::default()
        },
    )]);

    let env = env(&[("OPENAI_API_KEY", "test-key")]);

    resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[]).await.unwrap();

    let got = &cfg.models["smart"];
    assert_eq!(got.provider, "openai");
    assert_eq!(got.description, "Best available reasoning model.");
}

#[tokio::test]
async fn test_resolve_first_available_models_falls_back_to_local_provider() {
    let mut cfg = latest::Config::default();
    cfg.models = map([(
        "smart",
        ModelConfig {
            first_available: Some(vec![
                "anthropic/claude-sonnet-4-6".to_string(),
                "openai/gpt-5".to_string(),
                "dmr/ai/qwen3".to_string(),
            ]),
            ..Default::default()
        },
    )]);

    // No API keys: dmr needs none, so it is selected.
    resolve_first_available_models(&ctx(), &mut cfg, "", &no_env(), &[]).await.unwrap();

    let got = &cfg.models["smart"];
    assert_eq!(got.provider, "dmr");
    assert_eq!(got.model, "ai/qwen3");
}

#[tokio::test]
async fn test_resolve_first_available_models_named_candidate() {
    let mut cfg = latest::Config::default();
    cfg.models = map([
        (
            "claude",
            ModelConfig {
                provider: "anthropic".to_string(),
                model: "claude-sonnet-4-6".to_string(),
                ..Default::default()
            },
        ),
        (
            "gpt",
            ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-5".to_string(),
                ..Default::default()
            },
        ),
        (
            "smart",
            ModelConfig {
                first_available: Some(vec!["claude".to_string(), "gpt".to_string()]),
                ..Default::default()
            },
        ),
    ]);

    let env = env(&[("ANTHROPIC_API_KEY", "test-key")]);

    resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[]).await.unwrap();

    let got = &cfg.models["smart"];
    assert_eq!(got.provider, "anthropic");
    assert_eq!(got.model, "claude-sonnet-4-6");
}

/// Go `TestResolveFirstAvailableModels_PreservesConcreteCandidateOutputCapabilities`:
/// the regression for a selected candidate's owner-declared
/// output_capabilities.image — resolveCandidate returns a named model's
/// ModelConfig as-is, but a future change to that path (e.g. rebuilding the
/// struct field-by-field, or routing through ParseModelRef) could silently
/// drop it. A selector itself can never carry output_capabilities (see
/// crates/config's `model_config_validate_first_available` "combined with
/// output_capabilities" cases) — only a concrete candidate can — so this is
/// the only place that guarantee can be pinned end to end.
#[tokio::test]
async fn test_resolve_first_available_models_preserves_concrete_candidate_output_capabilities() {
    let mut cfg = latest::Config::default();
    cfg.models = map([
        (
            "gemini_image",
            ModelConfig {
                provider: "google".to_string(),
                model: "gemini-2.5-flash-image".to_string(),
                output_capabilities: Some(OutputCapabilitiesConfig { image: Some(true) }),
                ..Default::default()
            },
        ),
        (
            "smart",
            ModelConfig {
                first_available: Some(vec!["gemini_image".to_string(), "dmr/ai/qwen3".to_string()]),
                ..Default::default()
            },
        ),
    ]);

    let env = env(&[("GEMINI_API_KEY", "test-key")]);

    resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[]).await.unwrap();

    let got = &cfg.models["smart"];
    assert_eq!(got.provider, "google");
    assert_eq!(got.model, "gemini-2.5-flash-image");
    let caps = got
        .output_capabilities
        .as_ref()
        .expect("the selected concrete candidate's output_capabilities block must survive selection/resolution");
    assert_eq!(caps.image, Some(true));
}

#[tokio::test]
async fn test_resolve_first_available_models_skips_routing_candidate_with_missing_credentials() {
    let mut cfg = latest::Config::default();
    cfg.models = map([
        (
            "router",
            ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-5".to_string(),
                routing: vec![RoutingRule {
                    model: "anthropic/claude-sonnet-4-6".to_string(),
                    examples: vec!["reasoning".to_string()],
                }],
                ..Default::default()
            },
        ),
        (
            "smart",
            ModelConfig {
                first_available: Some(vec!["router".to_string(), "dmr/ai/qwen3".to_string()]),
                ..Default::default()
            },
        ),
    ]);

    let env = env(&[("OPENAI_API_KEY", "test-key")]);

    resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[]).await.unwrap();

    let got = &cfg.models["smart"];
    assert_eq!(got.provider, "dmr");
    assert_eq!(got.model, "ai/qwen3");
}

#[tokio::test]
async fn test_resolve_first_available_models_rejects_routing_candidate_with_nested_router() {
    let mut cfg = latest::Config::default();
    cfg.models = map([
        (
            "inner_router",
            ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-5".to_string(),
                routing: vec![RoutingRule {
                    model: "anthropic/claude-sonnet-4-6".to_string(),
                    examples: vec!["reasoning".to_string()],
                }],
                ..Default::default()
            },
        ),
        (
            "outer_router",
            ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-5".to_string(),
                routing: vec![RoutingRule {
                    model: "inner_router".to_string(),
                    examples: vec!["reasoning".to_string()],
                }],
                ..Default::default()
            },
        ),
        (
            "smart",
            ModelConfig {
                first_available: Some(vec!["outer_router".to_string(), "dmr/ai/qwen3".to_string()]),
                ..Default::default()
            },
        ),
    ]);

    let env = env(&[("OPENAI_API_KEY", "test-key")]);
    let err = resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[]).await.unwrap_err();
    assert!(
        err.to_string().contains("cannot be used as a first_available candidate dependency"),
        "{err}"
    );
}

#[tokio::test]
async fn test_resolve_first_available_models_gateway_selects_first() {
    let mut cfg = latest::Config::default();
    cfg.models = map([(
        "smart",
        ModelConfig {
            first_available: Some(vec![
                "anthropic/claude-sonnet-4-6".to_string(),
                "openai/gpt-5".to_string(),
            ]),
            ..Default::default()
        },
    )]);

    resolve_first_available_models(&ctx(), &mut cfg, "gateway:8080", &no_env(), &[])
        .await
        .unwrap();

    let got = &cfg.models["smart"];
    assert_eq!(got.provider, "anthropic");
    assert_eq!(got.model, "claude-sonnet-4-6");
}

#[tokio::test]
async fn test_resolve_first_available_models_gateway_skips_bypassing_candidate_with_missing_credentials() {
    let mut cfg = latest::Config::default();
    cfg.providers = map([(
        "my_endpoint",
        ProviderConfig {
            base_url: "https://llm.internal.example.com/v1".to_string(),
            token_key: "MY_TOKEN".to_string(),
            ..Default::default()
        },
    )]);
    cfg.models = map([
        (
            "direct",
            ModelConfig {
                provider: "anthropic".to_string(),
                model: "claude-sonnet-4-6".to_string(),
                bypass_models_gateway: true,
                ..Default::default()
            },
        ),
        (
            "smart",
            ModelConfig {
                first_available: Some(vec![
                    // custom base_url implies the bypass; MY_TOKEN unset
                    "my_endpoint/llama-3".to_string(),
                    // explicit bypass; ANTHROPIC_API_KEY unset
                    "direct".to_string(),
                    // gateway supplies credentials
                    "openai/gpt-5".to_string(),
                ]),
                ..Default::default()
            },
        ),
    ]);

    // Bypassing candidates dial their endpoint directly even under a gateway,
    // so they need their own credentials to be selected.
    resolve_first_available_models(&ctx(), &mut cfg, "gateway:8080", &no_env(), &[])
        .await
        .unwrap();

    let got = &cfg.models["smart"];
    assert_eq!(got.provider, "openai");
    assert_eq!(got.model, "gpt-5");
}

#[tokio::test]
async fn test_resolve_first_available_models_gateway_selects_bypassing_candidate_with_credentials() {
    let mut cfg = latest::Config::default();
    cfg.providers = map([(
        "my_endpoint",
        ProviderConfig {
            base_url: "https://llm.internal.example.com/v1".to_string(),
            token_key: "MY_TOKEN".to_string(),
            ..Default::default()
        },
    )]);
    cfg.models = map([(
        "smart",
        ModelConfig {
            first_available: Some(vec!["my_endpoint/llama-3".to_string(), "openai/gpt-5".to_string()]),
            ..Default::default()
        },
    )]);

    let env = env(&[("MY_TOKEN", "test-key")]);
    resolve_first_available_models(&ctx(), &mut cfg, "gateway:8080", &env, &[])
        .await
        .unwrap();

    let got = &cfg.models["smart"];
    assert_eq!(got.provider, "my_endpoint");
    assert_eq!(got.model, "llama-3");
}

#[tokio::test]
async fn test_resolve_first_available_models_no_candidate_available() {
    let mut cfg = latest::Config::default();
    cfg.models = map([(
        "smart",
        ModelConfig {
            first_available: Some(vec![
                "anthropic/claude-sonnet-4-6".to_string(),
                "openai/gpt-5".to_string(),
            ]),
            ..Default::default()
        },
    )]);

    let err = resolve_first_available_models(&ctx(), &mut cfg, "", &no_env(), &[])
        .await
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("No 'first_available' candidate has credentials configured."), "{msg}");
    assert!(msg.contains("Set the environment variables for at least one candidate:"), "{msg}");
    assert!(msg.contains(" - anthropic/claude-sonnet-4-6: ANTHROPIC_API_KEY"), "{msg}");
    assert!(msg.contains(" - openai/gpt-5: OPENAI_API_KEY"), "{msg}");
    assert!(msg.contains("export ANTHROPIC_API_KEY=<value>"), "{msg}");
    assert!(msg.contains("--env-from-file"), "{msg}");
    assert!(msg.contains(SECRETS_DOCS_URL), "{msg}");
    assert!(msg.contains(MODEL_SETUP_DOCS_URL), "{msg}");
}

#[tokio::test]
async fn test_resolve_first_available_models_invalid_candidate() {
    let mut cfg = latest::Config::default();
    cfg.models = map([(
        "smart",
        ModelConfig {
            first_available: Some(vec!["not-a-valid-ref".to_string()]),
            ..Default::default()
        },
    )]);

    let err = resolve_first_available_models(&ctx(), &mut cfg, "", &no_env(), &[])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not a known model"), "{err}");
}

#[tokio::test]
async fn test_resolve_first_available_models_unknown_provider() {
    let mut cfg = latest::Config::default();
    cfg.models = map([(
        "smart",
        ModelConfig {
            first_available: Some(vec!["unknown/model".to_string(), "dmr/ai/qwen3".to_string()]),
            ..Default::default()
        },
    )]);

    let err = resolve_first_available_models(&ctx(), &mut cfg, "", &no_env(), &[])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("uses unknown provider 'unknown'"), "{err}");
}

#[tokio::test]
async fn test_resolve_first_available_models_rejects_nested_selector() {
    let mut cfg = latest::Config::default();
    cfg.models = map([
        (
            "inner",
            ModelConfig {
                first_available: Some(vec!["dmr/ai/qwen3".to_string()]),
                ..Default::default()
            },
        ),
        (
            "smart",
            ModelConfig {
                first_available: Some(vec!["inner".to_string()]),
                ..Default::default()
            },
        ),
    ]);

    let err = resolve_first_available_models(&ctx(), &mut cfg, "", &no_env(), &[])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("itself a first_available selector"), "{err}");
}

#[tokio::test]
async fn test_resolve_first_available_models_ignores_unused_unavailable_selector() {
    let mut cfg = latest::Config::default();
    cfg.agents = Agents(vec![AgentConfig {
        name: "agent".to_string(),
        model: "used".to_string(),
        ..Default::default()
    }]);
    cfg.models = map([
        (
            "used",
            ModelConfig {
                first_available: Some(vec!["dmr/ai/qwen3".to_string()]),
                ..Default::default()
            },
        ),
        (
            "unused",
            ModelConfig {
                first_available: Some(vec!["anthropic/claude-sonnet-4-6".to_string()]),
                ..Default::default()
            },
        ),
    ]);

    resolve_first_available_models(&ctx(), &mut cfg, "", &no_env(), &[]).await.unwrap();

    assert_eq!(cfg.models["used"].provider, "dmr");
    assert!(cfg.models["unused"].is_first_available());
}

#[tokio::test]
async fn test_resolve_first_available_models_gemini_credentials_from_env_provider() {
    let mut cfg = latest::Config::default();
    cfg.agents = Agents(vec![AgentConfig {
        name: "agent".to_string(),
        model: "smart".to_string(),
        ..Default::default()
    }]);
    cfg.models = map([(
        "smart",
        ModelConfig {
            first_available: Some(vec![
                "google/gemini-2.5-pro".to_string(),
                "dmr/ai/qwen3".to_string(),
            ]),
            ..Default::default()
        },
    )]);
    let env = env(&[("GEMINI_API_KEY", "test-key")]);

    resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[]).await.unwrap();

    let got = &cfg.models["smart"];
    assert_eq!(got.provider, "google");
    assert_eq!(got.model, "gemini-2.5-pro");
}

#[tokio::test]
async fn test_resolve_first_available_models_process_env_does_not_affect_gemini_selection() {
    let _g = GLOBAL.lock().await;
    std::env::set_var("GEMINI_API_KEY", "process-key");

    let mut cfg = latest::Config::default();
    cfg.agents = Agents(vec![AgentConfig {
        name: "agent".to_string(),
        model: "smart".to_string(),
        ..Default::default()
    }]);
    cfg.models = map([(
        "smart",
        ModelConfig {
            first_available: Some(vec![
                "google/gemini-2.5-pro".to_string(),
                "dmr/ai/qwen3".to_string(),
            ]),
            ..Default::default()
        },
    )]);

    resolve_first_available_models(&ctx(), &mut cfg, "", &no_env(), &[]).await.unwrap();

    let got = &cfg.models["smart"];
    assert_eq!(got.provider, "dmr");
    assert_eq!(got.model, "ai/qwen3");

    std::env::remove_var("GEMINI_API_KEY");
}

#[tokio::test]
async fn test_resolve_first_available_models_rejects_routing_target_first_available_selector() {
    let mut cfg = latest::Config::default();
    cfg.agents = Agents(vec![AgentConfig {
        name: "agent".to_string(),
        model: "smart".to_string(),
        ..Default::default()
    }]);
    cfg.models = map([
        (
            "nested",
            ModelConfig {
                first_available: Some(vec!["anthropic/claude-sonnet-4-6".to_string()]),
                ..Default::default()
            },
        ),
        (
            "router",
            ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-5".to_string(),
                routing: vec![RoutingRule {
                    model: "nested".to_string(),
                    examples: vec!["reasoning".to_string()],
                }],
                ..Default::default()
            },
        ),
        (
            "smart",
            ModelConfig {
                first_available: Some(vec!["router".to_string(), "dmr/ai/qwen3".to_string()]),
                ..Default::default()
            },
        ),
    ]);

    let env = env(&[("OPENAI_API_KEY", "test-key")]);
    let err = resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[]).await.unwrap_err();
    assert!(
        err.to_string().contains("routing target 'nested' is a first_available selector"),
        "{err}"
    );
}

#[tokio::test]
async fn test_resolve_first_available_models_selects_unauthenticated_custom_provider() {
    let mut cfg = latest::Config::default();
    cfg.agents = Agents(vec![AgentConfig {
        name: "agent".to_string(),
        model: "smart".to_string(),
        ..Default::default()
    }]);
    cfg.providers = map([(
        "local_openai",
        ProviderConfig {
            base_url: "http://localhost:1234/v1".to_string(),
            ..Default::default()
        },
    )]);
    cfg.models = map([(
        "smart",
        ModelConfig {
            first_available: Some(vec!["local_openai/qwen3".to_string(), "dmr/ai/qwen3".to_string()]),
            ..Default::default()
        },
    )]);

    resolve_first_available_models(&ctx(), &mut cfg, "", &no_env(), &[]).await.unwrap();

    let got = &cfg.models["smart"];
    assert_eq!(got.provider, "local_openai");
    assert_eq!(got.model, "qwen3");
}

/// Stands in for Go's store-backed `NewChatGPTLoginProvider`: the Rust
/// default login source reports "not logged in" until ru-model lands the
/// ChatGPT token port, so the test injects the token the Go fixture serves
/// (`chatgpt-auth.json` with `{"access_token":"stored"}` +
/// `SetCredentialsPathForTests`). The value never reaches an assertion
/// directly — explicit ChatGPT token lookups bypass the login provider —
/// but the "model overrides provider" row needs it to make the login-endpoint
/// candidate available.
struct StoredLogin;

#[async_trait]
impl ChatGPTTokenSource for StoredLogin {
    async fn access_token(&self, _: &Context) -> Option<String> {
        Some("stored".to_string())
    }
}

#[tokio::test]
async fn test_first_available_chatgpt_requires_explicit_token_for_custom_endpoint() {
    // Go: t.Setenv("OPENAI_BASE_URL", "https://custom.invalid") for the whole
    // test, so the SDK override is what "provider inherits SDK override" sees.
    let _g = GLOBAL.lock().await;
    let prev_base_url = std::env::var("OPENAI_BASE_URL").ok();
    std::env::set_var("OPENAI_BASE_URL", "https://custom.invalid");

    struct Case {
        name: &'static str,
        model_url: &'static str,
        provider_url: &'static str,
        token: &'static str,
        want: &'static str,
    }
    let cases = [
        Case { name: "model URL", model_url: "https://custom.invalid", provider_url: "", token: "", want: "openai" },
        Case { name: "provider URL", model_url: "", provider_url: "https://custom.invalid", token: "", want: "openai" },
        Case { name: "provider inherits SDK override", model_url: "", provider_url: "", token: "", want: "openai" },
        Case { name: "explicit token", model_url: "", provider_url: "https://custom.invalid", token: "explicit", want: "work" },
        Case { name: "blank token", model_url: "", provider_url: "https://custom.invalid", token: "  ", want: "openai" },
        Case { name: "model overrides provider", model_url: "${env.CODEX_URL}", provider_url: "https://custom.invalid", token: "", want: "work" },
    ];

    for tc in cases {
        let mut values: Vec<(&str, &str)> = vec![
            ("OPENAI_API_KEY", "fallback"),
            ("CODEX_URL", "https://chatgpt.com/backend-api/codex/"),
        ];
        if !tc.token.is_empty() {
            values.push((CHATGPT_TOKEN_ENV_VAR, tc.token));
        }
        let mut cfg = latest::Config::default();
        cfg.models = map([
            (
                "smart",
                ModelConfig {
                    first_available: Some(vec!["custom".to_string(), "openai/gpt-5".to_string()]),
                    ..Default::default()
                },
            ),
            (
                "custom",
                ModelConfig {
                    provider: "work".to_string(),
                    model: "gpt-5.2".to_string(),
                    base_url: tc.model_url.to_string(),
                    ..Default::default()
                },
            ),
        ]);
        cfg.providers = map([(
            "work",
            ProviderConfig {
                provider: "chatgpt".to_string(),
                base_url: tc.provider_url.to_string(),
                ..Default::default()
            },
        )]);
        cfg.agents = Agents(vec![AgentConfig {
            name: "agent".to_string(),
            model: "custom".to_string(),
            ..Default::default()
        }]);
        let env: DynProvider = Arc::new(new_chain(vec![
            Arc::new(MapEnvProvider::new(values.iter().copied())),
            Arc::new(ChatGPTLoginProvider::with_source(Arc::new(StoredLogin))),
        ]));
        let (missing, _, tool_err) =
            gather_missing_env_vars(&ctx(), &cfg, "", &env, &[options::with_deferred_chatgpt_auth()]).await;
        assert!(tool_err.is_none(), "{}: {tool_err:?}", tc.name);
        if tc.want == "openai" {
            assert_eq!(missing, [CHATGPT_TOKEN_ENV_VAR], "{}", tc.name);
        } else {
            assert!(missing.is_empty(), "{}: {missing:?}", tc.name);
        }
        let refs = cfg.models["smart"].first_available.clone().unwrap_or_default();
        let (chosen, _) =
            select_first_available(&ctx(), &cfg, &refs, &BTreeSet::new(), "", &env, true).await.unwrap();
        assert_eq!(chosen.provider, tc.want, "{}", tc.name);
        if tc.want == "openai" {
            // Without the login provider in the chain the only candidate still
            // misses its explicit token, so selection must fail.
            let plain: DynProvider = Arc::new(MapEnvProvider::new(values.iter().copied()));
            let r = select_first_available(&ctx(), &cfg, &["custom".to_string()], &BTreeSet::new(), "", &plain, true).await;
            assert!(r.is_err(), "{}", tc.name);
        }
    }

    match prev_base_url {
        Some(v) => std::env::set_var("OPENAI_BASE_URL", v),
        None => std::env::remove_var("OPENAI_BASE_URL"),
    }
}

#[tokio::test]
async fn test_resolve_first_available_models_interactive_login_comes_after_available_candidates() {
    for (name, selected, pairs) in [
        (
            "other provider has credentials",
            "openai",
            vec![("OPENAI_API_KEY", "test-key")],
        ),
        (
            "first candidate has credentials",
            "chatgpt",
            vec![(CHATGPT_TOKEN_ENV_VAR, "test-key"), ("OPENAI_API_KEY", "test-key")],
        ),
        ("interactive login is last resort", "chatgpt", vec![]),
    ] {
        let mut cfg = latest::Config::default();
        cfg.models = map([(
            "smart",
            ModelConfig {
                first_available: Some(vec!["chatgpt/gpt-5.2".to_string(), "openai/gpt-5".to_string()]),
                ..Default::default()
            },
        )]);
        let env = env(&pairs);
        resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[options::with_deferred_chatgpt_auth()])
            .await
            .unwrap();
        assert_eq!(cfg.models["smart"].provider, selected, "{name}");
    }
}

// ---- compaction_test.go: TestResolveFirstAvailableModels_*

/// A first_available selector referenced only through a provider-level
/// compaction_model default must still be resolved at load time.
#[tokio::test]
async fn test_resolve_first_available_models_provider_compaction_model() {
    let mut cfg = latest::Config::default();
    cfg.agents = Agents(vec![AgentConfig {
        name: "root".to_string(),
        model: "primary".to_string(),
        ..Default::default()
    }]);
    cfg.providers = map([(
        "corp",
        ProviderConfig {
            provider: "anthropic".to_string(),
            compaction_model: "summarizer".to_string(),
            ..Default::default()
        },
    )]);
    cfg.models = map([
        (
            "primary",
            ModelConfig {
                provider: "corp".to_string(),
                model: "claude-sonnet-5-5".to_string(),
                ..Default::default()
            },
        ),
        (
            "summarizer",
            ModelConfig {
                first_available: Some(vec!["openai/gpt-4o-mini".to_string()]),
                ..Default::default()
            },
        ),
    ]);

    let env = env(&[("OPENAI_API_KEY", "test-key")]);
    resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[]).await.unwrap();

    let got = &cfg.models["summarizer"];
    assert_eq!(got.provider, "openai");
    assert_eq!(got.model, "gpt-4o-mini");
}

/// Same for a selector referenced through an agent-level compaction_model.
#[tokio::test]
async fn test_resolve_first_available_models_agent_compaction_model() {
    let mut cfg = latest::Config::default();
    cfg.agents = Agents(vec![AgentConfig {
        name: "root".to_string(),
        model: "primary".to_string(),
        compaction_model: "summarizer".to_string(),
        ..Default::default()
    }]);
    cfg.models = map([
        (
            "primary",
            ModelConfig {
                provider: "anthropic".to_string(),
                model: "claude-sonnet-5-5".to_string(),
                ..Default::default()
            },
        ),
        (
            "summarizer",
            ModelConfig {
                first_available: Some(vec!["openai/gpt-4o-mini".to_string()]),
                ..Default::default()
            },
        ),
    ]);

    let env = env(&[("OPENAI_API_KEY", "test-key")]);
    resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[]).await.unwrap();

    let got = &cfg.models["summarizer"];
    assert_eq!(got.provider, "openai");
    assert_eq!(got.model, "gpt-4o-mini");
}

// ---- title_test.go: TestResolveFirstAvailableModels_*

/// A first_available selector referenced only through a model-level
/// title_model must still be resolved at load time.
#[tokio::test]
async fn test_resolve_first_available_models_title_model() {
    let mut cfg = latest::Config::default();
    cfg.agents = Agents(vec![AgentConfig {
        name: "root".to_string(),
        model: "primary".to_string(),
        ..Default::default()
    }]);
    cfg.models = map([
        (
            "primary",
            ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-5".to_string(),
                title_model: "fast".to_string(),
                ..Default::default()
            },
        ),
        (
            "fast",
            ModelConfig {
                first_available: Some(vec![
                    "anthropic/claude-haiku-4-5".to_string(),
                    "openai/gpt-4o-mini".to_string(),
                ]),
                ..Default::default()
            },
        ),
    ]);

    let env = env(&[("OPENAI_API_KEY", "test-key")]);
    resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[]).await.unwrap();

    let got = &cfg.models["fast"];
    assert_eq!(got.provider, "openai");
    assert_eq!(got.model, "gpt-4o-mini");
}

/// Only the first configured model's title_model is used, matching
/// Go `EffectiveTitleModelRef`; a selector referenced by a later model stays
/// unused.
#[tokio::test]
async fn test_resolve_first_available_models_title_model_precedence() {
    let mut cfg = latest::Config::default();
    cfg.agents = Agents(vec![AgentConfig {
        name: "root".to_string(),
        model: "first,second".to_string(),
        ..Default::default()
    }]);
    cfg.models = map([
        (
            "first",
            ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-5".to_string(),
                title_model: "title-first".to_string(),
                ..Default::default()
            },
        ),
        (
            "second",
            ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-5".to_string(),
                title_model: "title-second".to_string(),
                ..Default::default()
            },
        ),
        (
            "title-first",
            ModelConfig {
                first_available: Some(vec!["openai/gpt-4o-mini".to_string()]),
                ..Default::default()
            },
        ),
        (
            "title-second",
            ModelConfig {
                first_available: Some(vec!["anthropic/claude-haiku-4-5".to_string()]),
                ..Default::default()
            },
        ),
    ]);

    let env = env(&[("OPENAI_API_KEY", "test-key")]);
    resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[]).await.unwrap();

    assert_eq!(cfg.models["title-first"].provider, "openai");
    assert!(cfg.models["title-second"].is_first_available());
}

/// A title_model selector with no candidate credentials reports the regular
/// first_available credential error instead of an unresolved empty provider.
#[tokio::test]
async fn test_resolve_first_available_models_title_model_without_credentials() {
    let mut cfg = latest::Config::default();
    cfg.agents = Agents(vec![AgentConfig {
        name: "root".to_string(),
        model: "primary".to_string(),
        ..Default::default()
    }]);
    cfg.models = map([
        (
            "primary",
            ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-5".to_string(),
                title_model: "fast".to_string(),
                ..Default::default()
            },
        ),
        (
            "fast",
            ModelConfig {
                first_available: Some(vec!["anthropic/claude-haiku-4-5".to_string()]),
                ..Default::default()
            },
        ),
    ]);

    let env = env(&[("OPENAI_API_KEY", "test-key")]);
    let err = resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[]).await.unwrap_err();
    assert!(
        err.to_string().contains("No 'first_available' candidate has credentials configured"),
        "{err}"
    );
}

/// A title_model on the candidate selected by a primary selector becomes the
/// effective title reference; a selector it names must still be resolved.
#[tokio::test]
async fn test_resolve_first_available_models_title_model_from_selected_candidate() {
    let mut cfg = latest::Config::default();
    cfg.agents = Agents(vec![AgentConfig {
        name: "root".to_string(),
        model: "smart,second".to_string(),
        ..Default::default()
    }]);
    cfg.models = map([
        (
            "smart",
            ModelConfig {
                first_available: Some(vec!["fast".to_string()]),
                ..Default::default()
            },
        ),
        (
            "fast",
            ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-4o-mini".to_string(),
                title_model: "title-fast".to_string(),
                ..Default::default()
            },
        ),
        (
            "second",
            ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-4o".to_string(),
                title_model: "title-second".to_string(),
                ..Default::default()
            },
        ),
        (
            "title-fast",
            ModelConfig {
                first_available: Some(vec!["openai/gpt-4o-mini".to_string()]),
                ..Default::default()
            },
        ),
        (
            "title-second",
            ModelConfig {
                first_available: Some(vec!["anthropic/claude-haiku-4-5".to_string()]),
                ..Default::default()
            },
        ),
    ]);

    let env = env(&[("OPENAI_API_KEY", "test-key")]);
    resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[]).await.unwrap();

    assert_eq!(cfg.models["smart"].provider, "openai");
    assert_eq!(cfg.models["smart"].model, "gpt-4o-mini");
    assert_eq!(cfg.models["smart"].title_model, "title-fast");
    assert_eq!(cfg.models["title-fast"].provider, "openai");
    assert_eq!(cfg.models["title-fast"].model, "gpt-4o-mini");
    // The fallback model's title selector is not effective and must not be
    // resolved (it has no credentials here).
    assert!(cfg.models["title-second"].is_first_available());
}

/// A fallback model's title_model selector must not be resolved (or fail the
/// load) when the winning primary candidate brings its own inline title_model.
#[tokio::test]
async fn test_resolve_first_available_models_unused_fallback_title_model() {
    let mut cfg = latest::Config::default();
    cfg.agents = Agents(vec![AgentConfig {
        name: "root".to_string(),
        model: "smart,second".to_string(),
        ..Default::default()
    }]);
    cfg.models = map([
        (
            "smart",
            ModelConfig {
                first_available: Some(vec!["fast".to_string()]),
                ..Default::default()
            },
        ),
        (
            "fast",
            ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-4o-mini".to_string(),
                title_model: "openai/gpt-4o-mini".to_string(),
                ..Default::default()
            },
        ),
        (
            "second",
            ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-4o".to_string(),
                title_model: "title-second".to_string(),
                ..Default::default()
            },
        ),
        (
            "title-second",
            ModelConfig {
                first_available: Some(vec!["anthropic/claude-haiku-4-5".to_string()]),
                ..Default::default()
            },
        ),
    ]);

    let env = env(&[("OPENAI_API_KEY", "test-key")]);
    resolve_first_available_models(&ctx(), &mut cfg, "", &env, &[]).await.unwrap();

    assert_eq!(cfg.models["smart"].provider, "openai");
    assert_eq!(cfg.models["smart"].title_model, "openai/gpt-4o-mini");
    assert!(cfg.models["title-second"].is_first_available());
}

// ---- Rust edge case (not in Go)

/// The error classification callers use in place of Go's
/// `MissingModelCredentials() bool` method: only the first_available variant
/// self-classifies (Go's `RequiredEnvError` carries the same signal as a
/// field, checked separately via `errors.AsType` in Go). `Error::wrap` keeps
/// the variant, mirroring Go's `%w`.
#[test]
fn test_missing_model_credentials_classification() {
    let err = Error::FirstAvailableMissingEnv(
        "No 'first_available' candidate has credentials configured.".to_string(),
    );
    assert!(err.missing_model_credentials());
    assert!(err.to_string().starts_with("No 'first_available'"));

    let wrapped = err.wrap("model 'smart'");
    assert!(wrapped.missing_model_credentials());
    assert!(wrapped.to_string().contains("model 'smart': No 'first_available'"));

    assert!(!Error::msg("boom").missing_model_credentials());
    assert!(!Error::RequiredEnv(RequiredEnvError {
        missing: vec!["OPENAI_API_KEY".to_string()],
        missing_model_credentials: true,
    })
    .missing_model_credentials());
}