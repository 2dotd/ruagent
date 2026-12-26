//! Port of `pkg/config/auto_test.go`.
//!
//! `TestDefaultModelsExistInModelsDev` is D (deferred): it needs
//! `modelsdev.NewDatabaseStore(embedded.Snapshot())` — the Rust modelsdev
//! store is in-memory only and has no embedded snapshot (see the configload
//! ledger). Go's `t.Run` subtests become labeled loop iterations (house
//! pattern); `TestAutoModelFallbackError`'s three parallel subtests stay three
//! fns so each runs even when another fails.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_platform::environment::{MapEnvProvider, NoEnvProvider};
use ruagent_platform::modelsdev::canonical_provider_id;

use super::*;

fn ctx() -> Context {
    Context::background()
}

fn env(pairs: &[(&str, &str)]) -> DynProvider {
    Arc::new(MapEnvProvider::new(pairs.iter().copied()))
}

fn no_env() -> DynProvider {
    Arc::new(NoEnvProvider::new())
}

/// Go's `lister := func(models []string, err error) DMRModelLister` closures.
struct TestLister {
    models: Vec<String>,
    err: Option<String>,
    called: Arc<AtomicBool>,
}

#[async_trait]
impl DmrModelLister for TestLister {
    async fn list(&self, _: &Context) -> ruagent_core::Result<Vec<String>> {
        self.called.store(true, Ordering::SeqCst);
        match &self.err {
            Some(msg) => Err(ruagent_core::Error::Other(anyhow::anyhow!(msg.clone()))),
            None => Ok(self.models.clone()),
        }
    }
}

fn lister(models: &[&str], err: Option<&str>) -> TestLister {
    TestLister {
        models: models.iter().map(|m| (*m).to_string()).collect(),
        err: err.map(str::to_string),
        called: Arc::new(AtomicBool::new(false)),
    }
}

fn as_lister(l: &TestLister) -> &dyn DmrModelLister {
    l
}

// ---- auto_test.go: TestAvailableProviders_NoGateway

#[allow(clippy::type_complexity)]
#[tokio::test]
async fn test_available_providers_no_gateway() {
    let tests: &[(&str, &[(&str, &str)], &str)] = &[
        (
            "anthropic api key present",
            &[("ANTHROPIC_API_KEY", "test-key")],
            "anthropic",
        ),
        (
            "openai api key present",
            &[("OPENAI_API_KEY", "test-key")],
            "openai",
        ),
        (
            "github copilot github token present",
            &[("GITHUB_TOKEN", "test-token")],
            "github-copilot",
        ),
        (
            "github copilot gh token present",
            &[("GH_TOKEN", "test-token")],
            "github-copilot",
        ),
        (
            "google api key present",
            &[("GOOGLE_API_KEY", "test-key")],
            "google",
        ),
        (
            "mistral api key present",
            &[("MISTRAL_API_KEY", "test-key")],
            "mistral",
        ),
        (
            "openrouter api key present",
            &[("OPENROUTER_API_KEY", "test-key")],
            "openrouter",
        ),
        (
            "api-route api key present",
            &[("API_ROUTE_API_KEY", "test-key")],
            "api-route",
        ),
        (
            "lunaroute api key present",
            &[("LUNAROUTE_API_KEY", "lr_test")],
            "lunaroute",
        ),
        (
            "orcarouter api key present",
            &[("ORCAROUTER_API_KEY", "test-key")],
            "orcarouter",
        ),
        (
            "atlascloud api key present",
            &[("ATLASCLOUD_API_KEY", "test-key")],
            "atlascloud",
        ),
        (
            "popnow api key present",
            &[("POPNOW_API_KEY", "test-key")],
            "popnow",
        ),
        (
            "opper api key present",
            &[("OPPER_API_KEY", "test-key")],
            "opper",
        ),
        (
            "runcrate api key present",
            &[("RUNCRATE_API_KEY", "test-key")],
            "runcrate",
        ),
        (
            "cloudgpu api key present",
            &[("CLOUDGPU_API_KEY", "test-key")],
            "cloudgpu",
        ),
        (
            "obscurify api key present",
            &[("OBSCURIFY_API_KEY", "test-key")],
            "obscurify",
        ),
        (
            "hopbase api key present",
            &[("HOPBASE_API_KEY", "test-key")],
            "hopbase",
        ),
        (
            "straitly api key present",
            &[("STRAITLY_API_KEY", "test-key")],
            "straitly",
        ),
        (
            "morse api key present",
            &[("MORSE_API_KEY", "test-key")],
            "morse",
        ),
        (
            "uncensoredlabs api key present",
            &[("UNCENSOREDLABS_API_KEY", "test-key")],
            "uncensoredlabs",
        ),
        (
            "infer api key present",
            &[("INFER_API_KEY", "test-key")],
            "infer",
        ),
        (
            "trustedrouter api key present",
            &[("TRUSTEDROUTER_API_KEY", "test-key")],
            "trustedrouter",
        ),
        (
            "lunomi api key present",
            &[("LUNOMI_API_KEY", "test-key")],
            "lunomi",
        ),
        (
            "nodecode api key present",
            &[("NODECODE_API_KEY", "test-key")],
            "nodecode",
        ),
        (
            "scrokroad api key present",
            &[("SCROKROAD_API_KEY", "test-key")],
            "scrokroad",
        ),
        (
            "airub api key present",
            &[("AIRUB_API_KEY", "test-key")],
            "airub",
        ),
        (
            "inference api key present",
            &[("INFERENCE_API_KEY", "test-key")],
            "inference",
        ),
        (
            "bf16 api key present",
            &[("BF16_API_KEY", "test-key")],
            "bf16",
        ),
        (
            "niceai api key present",
            &[("NICEAI_API_KEY", "test-key")],
            "niceai",
        ),
        (
            "baseten api key present",
            &[("BASETEN_API_KEY", "test-key")],
            "baseten",
        ),
        (
            "ovhcloud access token present",
            &[("OVH_AI_ENDPOINTS_ACCESS_TOKEN", "test-token")],
            "ovhcloud",
        ),
        (
            "daoxe api key present",
            &[("DAOXE_API_KEY", "test-key")],
            "daoxe",
        ),
        (
            "groq api key present",
            &[("GROQ_API_KEY", "test-key")],
            "groq",
        ),
        (
            "fireworks api key present",
            &[("FIREWORKS_API_KEY", "test-key")],
            "fireworks-ai",
        ),
        (
            "deepseek api key present",
            &[("DEEPSEEK_API_KEY", "test-key")],
            "deepseek",
        ),
        (
            "cerebras api key present",
            &[("CEREBRAS_API_KEY", "test-key")],
            "cerebras",
        ),
        (
            "together api key present",
            &[("TOGETHER_API_KEY", "test-key")],
            "togetherai",
        ),
        (
            "huggingface token present",
            &[("HF_TOKEN", "test-token")],
            "huggingface",
        ),
        (
            "moonshot api key present",
            &[("MOONSHOT_API_KEY", "test-key")],
            "moonshotai",
        ),
        (
            "vercel ai gateway key present",
            &[("AI_GATEWAY_API_KEY", "test-key")],
            "vercel",
        ),
        ("no api keys - defaults to dmr", &[], "dmr"),
        (
            "anthropic takes precedence over openai",
            &[
                ("ANTHROPIC_API_KEY", "test-key"),
                ("OPENAI_API_KEY", "test-key"),
            ],
            "anthropic",
        ),
        (
            "openai takes precedence over google",
            &[
                ("OPENAI_API_KEY", "test-key"),
                ("GOOGLE_API_KEY", "test-key"),
            ],
            "openai",
        ),
        (
            "google takes precedence over mistral",
            &[
                ("GOOGLE_API_KEY", "test-key"),
                ("MISTRAL_API_KEY", "test-key"),
            ],
            "google",
        ),
        (
            "mistral takes precedence over dmr",
            &[("MISTRAL_API_KEY", "test-key")],
            "mistral",
        ),
    ];

    for &(name, env_vars, expected_provider) in tests {
        let providers = available_providers(&ctx(), "", &env(env_vars)).await;
        assert!(!providers.is_empty(), "{name}");
        assert_eq!(providers[0], expected_provider, "{name}");
    }
}

// ---- auto_test.go: TestAvailableProviders_WithGateway

#[allow(clippy::type_complexity)]
#[tokio::test]
async fn test_available_providers_with_gateway() {
    let tests: &[(&str, &[(&str, &str)], &str)] = &[
        ("gateway present with no api keys", &[], "anthropic"),
        (
            "gateway present with anthropic api key",
            &[("ANTHROPIC_API_KEY", "test-key")],
            "anthropic",
        ),
        (
            "gateway present with openai api key",
            &[("OPENAI_API_KEY", "test-key")],
            "anthropic",
        ),
        (
            "gateway present with all api keys",
            &[
                ("ANTHROPIC_API_KEY", "test-key"),
                ("OPENAI_API_KEY", "test-key"),
                ("GOOGLE_API_KEY", "test-key"),
                ("MISTRAL_API_KEY", "test-key"),
            ],
            "anthropic",
        ),
    ];

    for &(name, env_vars, expected_provider) in tests {
        let providers = available_providers(&ctx(), "gateway:8080", &env(env_vars)).await;
        assert_eq!(providers.len(), 1, "{name}");
        assert_eq!(providers[0], expected_provider, "{name}");
    }
}

// ---- auto_test.go: TestAutoModelConfig

#[allow(clippy::type_complexity)]
#[tokio::test]
async fn test_auto_model_config() {
    let tests: &[(&str, &str, &[(&str, &str)], &str, &str, i64)] = &[
        (
            "anthropic provider",
            "",
            &[("ANTHROPIC_API_KEY", "test-key")],
            "anthropic",
            "claude-sonnet-5",
            32000,
        ),
        (
            "openai provider",
            "",
            &[("OPENAI_API_KEY", "test-key")],
            "openai",
            "gpt-5.6",
            32000,
        ),
        (
            "google provider",
            "",
            &[("GOOGLE_API_KEY", "test-key")],
            "google",
            "gemini-4-hydrogen",
            32000,
        ),
        (
            "mistral provider",
            "",
            &[("MISTRAL_API_KEY", "test-key")],
            "mistral",
            "mistral-small-latest",
            32000,
        ),
        (
            "openrouter provider",
            "",
            &[("OPENROUTER_API_KEY", "test-key")],
            "openrouter",
            "meta-llama/llama-4-maverick",
            32000,
        ),
        (
            "api-route provider",
            "",
            &[("API_ROUTE_API_KEY", "test-key")],
            "api-route",
            "gpt-6.1-sol",
            32000,
        ),
        (
            "opper provider",
            "",
            &[("OPPER_API_KEY", "test-key")],
            "opper",
            "claude-sonnet-4-6",
            32000,
        ),
        (
            "runcrate provider",
            "",
            &[("RUNCRATE_API_KEY", "test-key")],
            "runcrate",
            "deepseek-ai/DeepSeek-V4.1-Flash",
            32000,
        ),
        (
            "cloudgpu provider",
            "",
            &[("CLOUDGPU_API_KEY", "test-key")],
            "cloudgpu",
            "deepseek-v4.1-flash",
            32000,
        ),
        (
            "trustedrouter provider",
            "",
            &[("TRUSTEDROUTER_API_KEY", "test-key")],
            "trustedrouter",
            "trustedrouter/auto",
            32000,
        ),
        (
            "nodecode provider",
            "",
            &[("NODECODE_API_KEY", "test-key")],
            "nodecode",
            "nodecode-cyber-v1",
            32000,
        ),
        (
            "scrokroad provider",
            "",
            &[("SCROKROAD_API_KEY", "test-key")],
            "scrokroad",
            "deepseek-v4.1-flash",
            32000,
        ),
        (
            "inference provider",
            "",
            &[("INFERENCE_API_KEY", "test-key")],
            "inference",
            "glm-5.3",
            32000,
        ),
        (
            "lunaroute provider",
            "",
            &[("LUNAROUTE_API_KEY", "lr_test")],
            "lunaroute",
            "glm-5.3",
            32000,
        ),
        (
            "obscurify provider",
            "",
            &[("OBSCURIFY_API_KEY", "test-key")],
            "obscurify",
            "deepseek/deepseek-v4-flash",
            32000,
        ),
        (
            "hopbase provider",
            "",
            &[("HOPBASE_API_KEY", "test-key")],
            "hopbase",
            "glm-5.3",
            32000,
        ),
        (
            "straitly provider",
            "",
            &[("STRAITLY_API_KEY", "test-key")],
            "straitly",
            "deepseek/deepseek-v4-1-flash",
            32000,
        ),
        (
            "morse provider",
            "",
            &[("MORSE_API_KEY", "test-key")],
            "morse",
            "deepseek/deepseek-v4.1-flash",
            32000,
        ),
        (
            "uncensoredlabs provider",
            "",
            &[("UNCENSOREDLABS_API_KEY", "test-key")],
            "uncensoredlabs",
            "deepseek-v4.1-flash-fast",
            32000,
        ),
        (
            "lunomi provider",
            "",
            &[("LUNOMI_API_KEY", "test-key")],
            "lunomi",
            "deepseek-v4.1-flash-uncensored",
            32000,
        ),
        (
            "airub provider",
            "",
            &[("AIRUB_API_KEY", "test-key")],
            "airub",
            "claude-sonnet-5-5",
            32000,
        ),
        (
            "infer provider",
            "",
            &[("INFER_API_KEY", "test-key")],
            "infer",
            "infer/claude-opus-5-5:low-cost",
            32000,
        ),
        (
            "bf16 provider",
            "",
            &[("BF16_API_KEY", "test-key")],
            "bf16",
            "deepseek/deepseek-v4.1-flash-uncensored-fast",
            32000,
        ),
        (
            "niceai provider",
            "",
            &[("NICEAI_API_KEY", "test-key")],
            "niceai",
            "gpt-6.2-sol",
            32000,
        ),
        (
            "orcarouter provider",
            "",
            &[("ORCAROUTER_API_KEY", "test-key")],
            "orcarouter",
            "orcarouter/auto",
            32000,
        ),
        (
            "baseten provider",
            "",
            &[("BASETEN_API_KEY", "test-key")],
            "baseten",
            "deepseek-ai/DeepSeek-V4-Pro-0813",
            32000,
        ),
        (
            "ovhcloud provider",
            "",
            &[("OVH_AI_ENDPOINTS_ACCESS_TOKEN", "test-token")],
            "ovhcloud",
            "Qwen3.5-397B-A17B",
            32000,
        ),
        (
            "daoxe provider",
            "",
            &[("DAOXE_API_KEY", "test-key")],
            "daoxe",
            "claude-sonnet-4-6",
            32000,
        ),
        (
            "groq provider",
            "",
            &[("GROQ_API_KEY", "test-key")],
            "groq",
            "llama-3.3-70b-versatile",
            32000,
        ),
        (
            "fireworks provider",
            "",
            &[("FIREWORKS_API_KEY", "test-key")],
            "fireworks-ai",
            "accounts/fireworks/models/kimi-k3",
            32000,
        ),
        (
            "deepseek provider",
            "",
            &[("DEEPSEEK_API_KEY", "test-key")],
            "deepseek",
            "deepseek-v4-pro",
            32000,
        ),
        (
            "cerebras provider",
            "",
            &[("CEREBRAS_API_KEY", "test-key")],
            "cerebras",
            "gpt-oss-120b",
            32000,
        ),
        (
            "together provider",
            "",
            &[("TOGETHER_API_KEY", "test-key")],
            "togetherai",
            "Qwen/Qwen3.7-Plus",
            32000,
        ),
        (
            "huggingface provider",
            "",
            &[("HF_TOKEN", "test-token")],
            "huggingface",
            "meta-llama/Llama-3.3-70B-Instruct",
            32000,
        ),
        (
            "moonshot provider",
            "",
            &[("MOONSHOT_API_KEY", "test-key")],
            "moonshotai",
            "kimi-k3",
            32000,
        ),
        (
            "vercel provider",
            "",
            &[("AI_GATEWAY_API_KEY", "test-key")],
            "vercel",
            "openai/gpt-5.6-sol",
            32000,
        ),
        (
            "dmr provider (no api keys)",
            "",
            &[],
            "dmr",
            "ai/qwen3:latest",
            16000,
        ),
        (
            "gateway defaults to anthropic",
            "gateway:8080",
            &[],
            "anthropic",
            "claude-sonnet-5",
            32000,
        ),
    ];

    for &(name, gateway, env_vars, expected_provider, expected_model, expected_max_tokens) in tests
    {
        let model_config = auto_model_config(&ctx(), gateway, &env(env_vars), None, None).await;
        assert_eq!(model_config.provider, expected_provider, "{name}");
        assert_eq!(model_config.model, expected_model, "{name}");
        assert_eq!(model_config.max_tokens, Some(expected_max_tokens), "{name}");
    }
}

// ---- auto_test.go: TestPreferredMaxTokens

#[test]
fn test_preferred_max_tokens() {
    let tests = [
        ("dmr", 16000),
        ("openai", 32000),
        ("anthropic", 32000),
        ("google", 32000),
        ("mistral", 32000),
        ("openrouter", 32000),
        ("unknown-provider", 32000),
    ];

    for (provider, expected_tokens) in tests {
        assert_eq!(
            preferred_max_tokens(provider),
            Some(expected_tokens),
            "{provider}"
        );
    }
}

// ---- auto_test.go: TestDefaultModels

#[test]
fn test_default_models() {
    let defaults = default_models();

    // Test that the default-models map has all expected providers
    let expected_providers = [
        "openai",
        "anthropic",
        "google",
        "dmr",
        "mistral",
        "openrouter",
        "api-route",
        "orcarouter",
        "atlascloud",
        "popnow",
        "baseten",
        "ovhcloud",
        "groq",
        "fireworks-ai",
        "deepseek",
        "cerebras",
        "togetherai",
        "huggingface",
        "moonshotai",
        "vercel",
        "amazon-bedrock",
        "opencode",
        "opencode-go",
        "github-copilot",
    ];
    for provider in expected_providers {
        match defaults.get(provider) {
            Some(model) => assert!(
                !model.is_empty(),
                "Model for provider {provider} should not be empty"
            ),
            None => panic!("Provider {provider} should exist in DefaultModels"),
        }
    }

    // Test specific model values
    assert_eq!(defaults.get("openai").map(String::as_str), Some("gpt-5.6"));
    assert_eq!(
        defaults.get("github-copilot").map(String::as_str),
        Some("gpt-5.6-sol")
    );
    assert_eq!(
        defaults.get("anthropic").map(String::as_str),
        Some("claude-sonnet-5")
    );
    assert_eq!(
        defaults.get("google").map(String::as_str),
        Some("gemini-4-hydrogen")
    );
    assert_eq!(
        defaults.get("dmr").map(String::as_str),
        Some("ai/qwen3:latest")
    );
    assert_eq!(
        defaults.get("mistral").map(String::as_str),
        Some("mistral-small-latest")
    );
    assert_eq!(
        defaults.get("openrouter").map(String::as_str),
        Some("meta-llama/llama-4-maverick")
    );
    assert_eq!(
        defaults.get("orcarouter").map(String::as_str),
        Some("orcarouter/auto")
    );
    assert_eq!(
        defaults.get("lunaroute").map(String::as_str),
        Some("glm-5.3")
    );
    assert_eq!(
        defaults.get("cloudgpu").map(String::as_str),
        Some("deepseek-v4.1-flash")
    );
    assert_eq!(
        defaults.get("trustedrouter").map(String::as_str),
        Some("trustedrouter/auto")
    );
    assert_eq!(
        defaults.get("nodecode").map(String::as_str),
        Some("nodecode-cyber-v1")
    );
    assert_eq!(
        defaults.get("scrokroad").map(String::as_str),
        Some("deepseek-v4.1-flash")
    );
    assert_eq!(
        defaults.get("inference").map(String::as_str),
        Some("glm-5.3")
    );
    assert_eq!(
        defaults.get("atlascloud").map(String::as_str),
        Some("qwen/qwen3.8-max")
    );
    assert_eq!(
        defaults.get("popnow").map(String::as_str),
        Some("deepseek/v4-flash/chat")
    );
    assert_eq!(
        defaults.get("baseten").map(String::as_str),
        Some("deepseek-ai/DeepSeek-V4-Pro-0813")
    );
    assert_eq!(
        defaults.get("ovhcloud").map(String::as_str),
        Some("Qwen3.5-397B-A17B")
    );
    assert_eq!(
        defaults.get("groq").map(String::as_str),
        Some("llama-3.3-70b-versatile")
    );
    assert_eq!(
        defaults.get("fireworks-ai").map(String::as_str),
        Some("accounts/fireworks/models/kimi-k3")
    );
    assert_eq!(
        defaults.get("deepseek").map(String::as_str),
        Some("deepseek-v4-pro")
    );
    assert_eq!(
        defaults.get("cerebras").map(String::as_str),
        Some("gpt-oss-120b")
    );
    assert_eq!(
        defaults.get("togetherai").map(String::as_str),
        Some("Qwen/Qwen3.7-Plus")
    );
    assert_eq!(
        defaults.get("huggingface").map(String::as_str),
        Some("meta-llama/Llama-3.3-70B-Instruct")
    );
    assert_eq!(
        defaults.get("moonshotai").map(String::as_str),
        Some("kimi-k3")
    );
    assert_eq!(
        defaults.get("vercel").map(String::as_str),
        Some("openai/gpt-5.6-sol")
    );
    assert_eq!(
        defaults.get("amazon-bedrock").map(String::as_str),
        Some("global.anthropic.claude-sonnet-5")
    );
    assert_eq!(
        defaults.get("opencode-go").map(String::as_str),
        Some("deepseek-v4.1-flash")
    );
    assert_eq!(
        defaults.get("opencode").map(String::as_str),
        Some("deepseek-v4-flash-free")
    );
}

// ---- auto_test.go: TestAutoModelConfig_IntegrationWithDefaultModels

#[tokio::test]
async fn test_auto_model_config_integration_with_default_models() {
    // Verify that auto_model_config always returns a model from the defaults
    let providers = [
        "openai",
        "anthropic",
        "google",
        "mistral",
        "openrouter",
        "api-route",
        "orcarouter",
        "atlascloud",
        "popnow",
        "cloudgpu",
        "trustedrouter",
        "nodecode",
        "scrokroad",
        "inference",
        "baseten",
        "ovhcloud",
        "groq",
        "fireworks-ai",
        "deepseek",
        "cerebras",
        "togetherai",
        "huggingface",
        "moonshotai",
        "vercel",
        "opencode",
        "github-copilot",
    ];

    for provider in providers {
        // Set the appropriate API key for the provider
        let env_vars: Vec<(&str, &str)> = match provider {
            "openai" => vec![("OPENAI_API_KEY", "test-key")],
            "github-copilot" => vec![("GITHUB_TOKEN", "test-key")],
            "anthropic" => vec![("ANTHROPIC_API_KEY", "test-key")],
            "google" => vec![("GOOGLE_API_KEY", "test-key")],
            "mistral" => vec![("MISTRAL_API_KEY", "test-key")],
            "openrouter" => vec![("OPENROUTER_API_KEY", "test-key")],
            "api-route" => vec![("API_ROUTE_API_KEY", "test-key")],
            "orcarouter" => vec![("ORCAROUTER_API_KEY", "test-key")],
            "atlascloud" => vec![("ATLASCLOUD_API_KEY", "test-key")],
            "popnow" => vec![("POPNOW_API_KEY", "test-key")],
            "cloudgpu" => vec![("CLOUDGPU_API_KEY", "test-key")],
            "trustedrouter" => vec![("TRUSTEDROUTER_API_KEY", "test-key")],
            "nodecode" => vec![("NODECODE_API_KEY", "test-key")],
            "scrokroad" => vec![("SCROKROAD_API_KEY", "test-key")],
            "inference" => vec![("INFERENCE_API_KEY", "test-key")],
            "baseten" => vec![("BASETEN_API_KEY", "test-key")],
            "ovhcloud" => vec![("OVH_AI_ENDPOINTS_ACCESS_TOKEN", "test-token")],
            "groq" => vec![("GROQ_API_KEY", "test-key")],
            "fireworks-ai" => vec![("FIREWORKS_API_KEY", "test-key")],
            "deepseek" => vec![("DEEPSEEK_API_KEY", "test-key")],
            "cerebras" => vec![("CEREBRAS_API_KEY", "test-key")],
            "togetherai" => vec![("TOGETHER_API_KEY", "test-key")],
            "huggingface" => vec![("HF_TOKEN", "test-token")],
            "moonshotai" => vec![("MOONSHOT_API_KEY", "test-key")],
            "vercel" => vec![("AI_GATEWAY_API_KEY", "test-key")],
            "opencode" => vec![("OPENCODE_API_KEY", "test-key")],
            _ => Vec::new(),
        };

        let model_config = auto_model_config(&ctx(), "", &env(&env_vars), None, None).await;

        // Verify the returned model matches the default-models entry
        let expected_model = defaults_model(provider);
        assert_eq!(model_config.model, expected_model, "{provider}");
        assert_eq!(model_config.provider, provider, "{provider}");
    }

    // opencode-go shares OPENCODE_API_KEY with opencode-zen, so it can never be
    // auto-selected when the env var is set (zen wins due to cloud_providers
    // ordering). Test it via a user-specified default model instead.
    let model_config = auto_model_config(
        &ctx(),
        "",
        &env(&[("OPENCODE_API_KEY", "test-key")]),
        Some(&latest::ModelConfig {
            provider: "opencode-go".to_string(),
            model: defaults_model("opencode-go"),
            ..Default::default()
        }),
        None,
    )
    .await;
    assert_eq!(model_config.provider, "opencode-go");
    assert_eq!(model_config.model, defaults_model("opencode-go"));

    // Test dmr provider (no API keys)
    let model_config = auto_model_config(&ctx(), "", &no_env(), None, None).await;
    assert_eq!(model_config.provider, "dmr");
    assert_eq!(model_config.model, defaults_model("dmr"));
    assert_eq!(model_config.max_tokens, Some(16000));
}

/// Go `DefaultModels[provider]`: the zero value when the provider is absent.
fn defaults_model(provider: &str) -> String {
    default_models().get(provider).cloned().unwrap_or_default()
}

// ---- auto_test.go: TestAvailableProviders_PrecedenceOrder

#[tokio::test]
async fn test_available_providers_precedence_order() {
    // All keys present - anthropic should win
    let e = env(&[
        ("ANTHROPIC_API_KEY", "test-key"),
        ("OPENAI_API_KEY", "test-key"),
        ("GOOGLE_API_KEY", "test-key"),
        ("MISTRAL_API_KEY", "test-key"),
        ("OPENCODE_API_KEY", "test-key"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "anthropic");

    // No anthropic - openai should win
    let e = env(&[
        ("OPENAI_API_KEY", "test-key"),
        ("GOOGLE_API_KEY", "test-key"),
        ("MISTRAL_API_KEY", "test-key"),
        ("OPENCODE_API_KEY", "test-key"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "openai");

    // No anthropic or openai - google should win
    let e = env(&[
        ("GOOGLE_API_KEY", "test-key"),
        ("MISTRAL_API_KEY", "test-key"),
        ("OPENCODE_API_KEY", "test-key"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "google");

    // No anthropic, openai, or google - mistral should win
    let e = env(&[
        ("MISTRAL_API_KEY", "test-key"),
        ("OPENROUTER_API_KEY", "test-key"),
        ("OPENCODE_API_KEY", "test-key"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "mistral");

    // No higher-priority providers - openrouter should win before opencode
    let e = env(&[
        ("OPENROUTER_API_KEY", "test-key"),
        ("OPENCODE_API_KEY", "test-key"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "openrouter");

    // openrouter wins over baseten
    let e = env(&[
        ("OPENROUTER_API_KEY", "test-key"),
        ("BASETEN_API_KEY", "test-key"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "openrouter");

    // baseten wins over opencode
    let e = env(&[
        ("BASETEN_API_KEY", "test-key"),
        ("OPENCODE_API_KEY", "test-key"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "baseten");

    // baseten wins over ovhcloud
    let e = env(&[
        ("BASETEN_API_KEY", "test-key"),
        ("OVH_AI_ENDPOINTS_ACCESS_TOKEN", "test-token"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "baseten");

    // ovhcloud wins over groq
    let e = env(&[
        ("OVH_AI_ENDPOINTS_ACCESS_TOKEN", "test-token"),
        ("GROQ_API_KEY", "test-key"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "ovhcloud");

    // groq wins over fireworks
    let e = env(&[
        ("GROQ_API_KEY", "test-key"),
        ("FIREWORKS_API_KEY", "test-key"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "groq");

    // fireworks wins over deepseek
    let e = env(&[
        ("FIREWORKS_API_KEY", "test-key"),
        ("DEEPSEEK_API_KEY", "test-key"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "fireworks-ai");

    // deepseek wins over cerebras
    let e = env(&[
        ("DEEPSEEK_API_KEY", "test-key"),
        ("CEREBRAS_API_KEY", "test-key"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "deepseek");

    // cerebras wins over together
    let e = env(&[
        ("CEREBRAS_API_KEY", "test-key"),
        ("TOGETHER_API_KEY", "test-key"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "cerebras");

    // together wins over huggingface
    let e = env(&[("TOGETHER_API_KEY", "test-key"), ("HF_TOKEN", "test-token")]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "togetherai");

    // huggingface wins over moonshot
    let e = env(&[("HF_TOKEN", "test-token"), ("MOONSHOT_API_KEY", "test-key")]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "huggingface");

    // moonshot wins over vercel
    let e = env(&[
        ("MOONSHOT_API_KEY", "test-key"),
        ("AI_GATEWAY_API_KEY", "test-key"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "moonshotai");

    // vercel wins over amazon-bedrock
    let e = env(&[
        ("AI_GATEWAY_API_KEY", "test-key"),
        ("AWS_ACCESS_KEY_ID", "test-key"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "vercel");

    // Only OPENCODE_API_KEY set - opencode-zen should win (higher priority
    // than opencode-go)
    let e = env(&[("OPENCODE_API_KEY", "test-key")]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "opencode");

    // No keys at all - dmr should be selected
    let e = no_env();
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "dmr");
}

// ---- auto_test.go: TestAvailableProviders_ChatGPTLogin

#[tokio::test]
async fn test_available_providers_chatgpt_login() {
    // A ChatGPT sign-in (served as the virtual CHATGPT_OAUTH_TOKEN variable)
    // makes the chatgpt provider available.
    let e = env(&[("CHATGPT_OAUTH_TOKEN", "access-token")]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "chatgpt");

    // An explicit OPENAI_API_KEY keeps priority so adding a sign-in never
    // changes auto-selection for existing API-key users.
    let e = env(&[
        ("OPENAI_API_KEY", "test-key"),
        ("CHATGPT_OAUTH_TOKEN", "access-token"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "openai");

    // The sign-in wins over lower-priority providers.
    let e = env(&[
        ("CHATGPT_OAUTH_TOKEN", "access-token"),
        ("MISTRAL_API_KEY", "test-key"),
    ]);
    let providers = available_providers(&ctx(), "", &e).await;
    assert_eq!(providers[0], "chatgpt");
}

// ---- auto_test.go: TestAutoModelConfig_ChatGPT

#[tokio::test]
async fn test_auto_model_config_chatgpt() {
    let e = env(&[("CHATGPT_OAUTH_TOKEN", "access-token")]);

    let model_config = auto_model_config(&ctx(), "", &e, None, None).await;

    assert_eq!(model_config.provider, "chatgpt");
    assert_eq!(model_config.model, defaults_model("chatgpt"));
}

// ---- auto_test.go: TestAutoModelConfig_UserDefaultModel

#[allow(clippy::type_complexity)]
#[tokio::test]
async fn test_auto_model_config_user_default_model() {
    let tests: &[(
        &str,
        Option<latest::ModelConfig>,
        &[(&str, &str)],
        &str,
        &str,
        i64,
    )] = &[
        (
            "user default model overrides auto detection",
            Some(latest::ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-4o".to_string(),
                ..Default::default()
            }),
            &[("ANTHROPIC_API_KEY", "test-key")],
            "openai",
            "gpt-4o",
            32000,
        ),
        (
            "user default model with dmr provider",
            Some(latest::ModelConfig {
                provider: "dmr".to_string(),
                model: "ai/llama3.2".to_string(),
                ..Default::default()
            }),
            &[("OPENAI_API_KEY", "test-key")],
            "dmr",
            "ai/llama3.2",
            16000,
        ),
        (
            "user default model with anthropic provider",
            Some(latest::ModelConfig {
                provider: "anthropic".to_string(),
                model: "claude-sonnet-4-0".to_string(),
                ..Default::default()
            }),
            &[],
            "anthropic",
            "claude-sonnet-4-0",
            32000,
        ),
        (
            "nil default model falls back to auto detection",
            None,
            &[("GOOGLE_API_KEY", "test-key")],
            "google",
            "gemini-4-hydrogen",
            32000,
        ),
        (
            "empty provider falls back to auto detection",
            Some(latest::ModelConfig {
                provider: String::new(),
                model: "model-only".to_string(),
                ..Default::default()
            }),
            &[("MISTRAL_API_KEY", "test-key")],
            "mistral",
            "mistral-small-latest",
            32000,
        ),
        (
            "empty model falls back to auto detection",
            Some(latest::ModelConfig {
                provider: "openai".to_string(),
                model: String::new(),
                ..Default::default()
            }),
            &[("ANTHROPIC_API_KEY", "test-key")],
            "anthropic",
            "claude-sonnet-5",
            32000,
        ),
    ];

    for tt in tests {
        let model_config = auto_model_config(&ctx(), "", &env(tt.2), tt.1.as_ref(), None).await;
        assert_eq!(model_config.provider, tt.3, "{}", tt.0);
        assert_eq!(model_config.model, tt.4, "{}", tt.0);
        assert_eq!(model_config.max_tokens, Some(tt.5), "{}", tt.0);
    }
}

// ---- auto_test.go: TestAutoModelConfig_UserDefaultModelWithOptions

#[tokio::test]
async fn test_auto_model_config_user_default_model_with_options() {
    // Test that user-provided options like max_tokens, thinking_budget are
    // preserved
    let default_model = latest::ModelConfig {
        provider: "anthropic".to_string(),
        model: "claude-sonnet-5-5".to_string(),
        max_tokens: Some(64000),
        thinking_budget: Some(latest::ThinkingBudget::tokens(10000)),
        ..Default::default()
    };

    let model_config = auto_model_config(&ctx(), "", &no_env(), Some(&default_model), None).await;

    assert_eq!(model_config.provider, "anthropic");
    assert_eq!(model_config.model, "claude-sonnet-5-5");
    assert_eq!(model_config.max_tokens, Some(64000));
    let thinking = model_config
        .thinking_budget
        .as_ref()
        .expect("thinking budget preserved");
    assert_eq!(thinking.tokens, 10000);
}

// ---- auto_test.go: TestAutoModelConfig_DMRLocalModels

#[tokio::test]
async fn test_auto_model_config_dmr_local_models() {
    let tests: Vec<(&str, Option<TestLister>, String)> = vec![
        (
            "nil lister keeps the static default",
            None,
            defaults_model("dmr"),
        ),
        (
            "default model already pulled is used",
            Some(lister(&["ai/gemma3:latest", "ai/qwen3:latest"], None)),
            "ai/qwen3:latest".to_string(),
        ),
        (
            "default not pulled falls back to first installed model",
            Some(lister(&["ai/llama3.2:latest", "ai/smollm2:latest"], None)),
            "ai/llama3.2:latest".to_string(),
        ),
        (
            "default model under a different tag is preferred over other models",
            Some(lister(&["ai/gemma3:latest", "ai/qwen3:Q4_K_M"], None)),
            "ai/qwen3:Q4_K_M".to_string(),
        ),
        (
            "embedding-only models are skipped, default retained",
            Some(lister(&["ai/embeddinggemma", "ai/nomic-embed-text"], None)),
            defaults_model("dmr"),
        ),
        (
            "embedding models are skipped when a chat model exists",
            Some(lister(&["ai/embeddinggemma", "ai/mistral:latest"], None)),
            "ai/mistral:latest".to_string(),
        ),
        (
            "discovery error keeps the static default",
            Some(lister(&[], Some("dmr unreachable"))),
            defaults_model("dmr"),
        ),
        (
            "empty list keeps the static default",
            Some(lister(&[], None)),
            defaults_model("dmr"),
        ),
    ];

    for (name, lister_case, expected_model) in &tests {
        let model_config = auto_model_config(
            &ctx(),
            "",
            &no_env(),
            None,
            lister_case.as_ref().map(as_lister),
        )
        .await;
        assert_eq!(model_config.provider, "dmr", "{name}");
        assert_eq!(model_config.model, *expected_model, "{name}");
        assert_eq!(model_config.max_tokens, Some(16000), "{name}");
    }
}

// ---- auto_test.go: TestPickDMRModel

#[tokio::test]
async fn test_pick_dmr_model() {
    let tests: Vec<(&str, Option<TestLister>, &str, bool)> = vec![
        (
            "nil lister keeps default, not local",
            None,
            "ai/qwen3",
            false,
        ),
        (
            "default pulled is local",
            Some(lister(&["ai/qwen3"], None)),
            "ai/qwen3",
            true,
        ),
        (
            "repo match under different tag is local",
            Some(lister(&["ai/qwen3:Q4_K_M"], None)),
            "ai/qwen3:Q4_K_M",
            true,
        ),
        (
            "first chat-capable installed is local",
            Some(lister(&["qwen3:4B-UD-Q4_K_XL"], None)),
            "qwen3:4B-UD-Q4_K_XL",
            true,
        ),
        (
            "embedding-only keeps default, not local",
            Some(lister(&["ai/embeddinggemma"], None)),
            "ai/qwen3",
            false,
        ),
        (
            "discovery error keeps default, not local",
            Some(lister(&[], Some("dmr down"))),
            "ai/qwen3",
            false,
        ),
        (
            "empty list keeps default, not local",
            Some(lister(&[], None)),
            "ai/qwen3",
            false,
        ),
    ];

    for (name, lister_case, expected_model, expected_local) in &tests {
        let (model, found_local) =
            pick_dmr_model(&ctx(), "ai/qwen3", lister_case.as_ref().map(as_lister)).await;
        assert_eq!(model, *expected_model, "{name}");
        assert_eq!(found_local, *expected_local, "{name}");
    }
}

// ---- auto_test.go: TestPreferLocalDMRModels

fn smart_cfg(provider: &str, model: &str) -> latest::Config {
    let mut cfg = latest::Config::default();
    cfg.models.insert(
        "smart".to_string(),
        latest::ModelConfig {
            provider: provider.to_string(),
            model: model.to_string(),
            ..Default::default()
        },
    );
    cfg
}

#[tokio::test]
async fn test_prefer_local_dmr_models() {
    let selectors = BTreeSet::from(["smart".to_string()]);

    // uses a locally-pulled model and reports no fallback
    let mut cfg = smart_cfg("dmr", "ai/qwen3");
    let l = lister(&["qwen3:4B-UD-Q4_K_XL"], None);
    let no_local = prefer_local_dmr_models(&ctx(), &mut cfg, &selectors, Some(&l)).await;
    assert_eq!(cfg.models["smart"].model, "qwen3:4B-UD-Q4_K_XL");
    assert!(!no_local.contains("smart"));

    // no usable local model leaves default and flags the selector
    let mut cfg = smart_cfg("dmr", "ai/qwen3");
    let l = lister(&[], None);
    let no_local = prefer_local_dmr_models(&ctx(), &mut cfg, &selectors, Some(&l)).await;
    assert_eq!(cfg.models["smart"].model, "ai/qwen3");
    assert!(no_local.contains("smart"));

    // non-dmr resolved selector is untouched
    let mut cfg = smart_cfg("anthropic", "claude-sonnet-4-6");
    let l = lister(&[], None);
    let no_local = prefer_local_dmr_models(&ctx(), &mut cfg, &selectors, Some(&l)).await;
    assert_eq!(cfg.models["smart"].model, "claude-sonnet-4-6");
    assert!(no_local.is_empty());
    assert!(
        !l.called.load(Ordering::SeqCst),
        "lister must not run for a non-dmr selection"
    );
}

// ---- auto_test.go: TestAutoModelConfig_DMRListerNotConsultedForCloudProvider

#[tokio::test]
async fn test_auto_model_config_dmr_lister_not_consulted_for_cloud_provider() {
    let l = TestLister {
        models: vec!["ai/qwen3:latest".to_string()],
        err: None,
        called: Arc::new(AtomicBool::new(false)),
    };

    // A cloud provider is available, so the DMR lister must never run.
    let model_config = auto_model_config(
        &ctx(),
        "",
        &env(&[("ANTHROPIC_API_KEY", "test-key")]),
        None,
        Some(&l),
    )
    .await;

    assert_eq!(model_config.provider, "anthropic");
    assert!(
        !l.called.load(Ordering::SeqCst),
        "DMR lister should not be consulted when a cloud provider is selected"
    );
}

// ---- auto_test.go: TestAutoModelFallbackError

#[test]
fn test_auto_model_fallback_error_without_cause() {
    let err = AutoModelFallbackError { cause: None };
    let msg = err.to_string();
    assert!(msg.contains("No model is currently available"));
    assert!(msg.contains("docker agent setup"));
    assert!(msg.contains("docker model pull"));
    assert!(msg.contains("ANTHROPIC_API_KEY"));
    assert!(msg.contains(MODEL_SETUP_DOCS_URL));
    assert!(!msg.contains("Could not initialize"));
}

#[test]
fn test_auto_model_fallback_error_with_cause() {
    // Go: errors.New("model pull declined by user") + assert.ErrorIs. Rust
    // compares the surfaced source text instead of pointer identity.
    let err = AutoModelFallbackError {
        cause: Some(Box::new(PullDeclinedError)),
    };
    assert!(err.to_string().contains("model pull declined by user"));
    let source = std::error::Error::source(&err).expect("cause must be unwrappable");
    assert_eq!(source.to_string(), "model pull declined by user");
}

/// Go's `errors.New("model pull declined by user")` stand-in: anyhow::Error
/// does not implement std::error::Error, so the cause needs a concrete type.
#[derive(Debug)]
struct PullDeclinedError;

impl std::fmt::Display for PullDeclinedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "model pull declined by user")
    }
}

impl std::error::Error for PullDeclinedError {}

#[test]
fn test_auto_model_fallback_error_pull_cause_summarized() {
    // A cause that carries its own multi-line "To fix this" guidance must be
    // reduced to its one-line summary so the two blocks don't stack. Go uses a
    // stubPullError; Rust probes the one production summarizer
    // (ModelNotAvailableError), whose Display carries the same verbose
    // guidance ("To resolve this ...").
    let cause = ModelNotAvailableError {
        model: "ai/qwen3".to_string(),
    };
    assert!(
        cause.to_string().contains("To resolve this"),
        "the cause carries verbose guidance"
    );
    let err = AutoModelFallbackError {
        cause: Some(Box::new(cause)),
    };
    let msg = err.to_string();

    assert!(msg
        .contains("Could not initialize the auto-selected model: model ai/qwen3 is not pulled in Docker Model Runner"));
    assert!(!msg.contains("To resolve this"));
    // Exactly one remediation block (the one AutoModelFallbackError owns).
    assert_eq!(msg.matches("To fix this").count(), 1);
    let source = std::error::Error::source(&err).expect("cause must be unwrappable");
    assert!(source.to_string().contains("model ai/qwen3 is not pulled"));
}

// ---- auto_test.go: TestCloudProviderEnvVars

#[test]
fn test_cloud_provider_env_vars() {
    let mut providers = cloud_provider_env_vars();
    let table = cloud_providers();

    // Must mirror the auto-selection table: same providers, same priority
    // order, same detection variables.
    assert_eq!(providers.len(), table.len());
    for (i, p) in providers.iter().enumerate() {
        assert_eq!(table[i].name, p.provider);
        assert_eq!(table[i].env_vars, p.env_vars);
    }

    // Mutating the returned slices must not corrupt the package table.
    providers[0].env_vars[0] = "MUTATED".to_string();
    assert_ne!(table[0].env_vars[0], "MUTATED");

    let copilot_idx = providers
        .iter()
        .position(|p| p.provider == "github-copilot")
        .expect("github-copilot must be listed");
    assert_eq!(
        providers[copilot_idx].env_vars,
        ["GITHUB_TOKEN", "GH_TOKEN"]
    );
}

// ---- auto_test.go: TestCloudProvidersCanonical
// (TestDefaultModelsExistInModelsDev is D — see the module doc.)

#[test]
fn test_cloud_providers_canonical() {
    for cfg in cloud_providers() {
        assert_eq!(canonical_provider_id(&cfg.name), cfg.name);
        assert!(catalog::is_known_provider(&cfg.name), "{}", cfg.name);
        assert!(default_models().contains_key(&cfg.name), "{}", cfg.name);
    }
}
