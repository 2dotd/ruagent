//! Port of `pkg/model/provider/defaults.go`: provider-type resolution and the
//! defaults pipeline applied before a leaf provider is constructed.

use serde_json::Value;

use crate::config::{
    budget_is_disabled, environment, ModelConfig, ModelConfigExt, ProviderConfig, Providers,
    ThinkingBudget,
};
use crate::modelinfo;
use crate::modelsdev::canonical_provider_id;
use crate::provider::catalog;

/// `provider_opts.api_type` > catalog alias `api_type` > provider name.
pub fn resolve_provider_type(cfg: &ModelConfig) -> String {
    if let Some(t) = cfg.opt_str("api_type").filter(|t| !t.is_empty()) {
        return t.to_string();
    }
    if let Some(alias) = catalog::find(&cfg.provider).filter(|a| !a.api_type.is_empty()) {
        return alias.api_type.clone();
    }
    cfg.provider.clone()
}

/// Registry key a config is served by once custom providers and aliases apply.
pub fn resolve_type(cfg: &ModelConfig, custom: Option<&Providers>) -> String {
    resolve_provider_type(&apply_provider_defaults(cfg, custom))
}

pub(crate) fn resolve_effective_provider(cfg: &ProviderConfig) -> &str {
    if cfg.provider.is_empty() {
        "openai"
    } else {
        &cfg.provider
    }
}

pub(crate) fn default_openai_api_type(model: &str) -> &'static str {
    if modelinfo::supports_responses_api(model) {
        "openai_responses"
    } else {
        "openai_chatcompletions"
    }
}

pub(crate) fn is_openai_compatible_provider(provider_type: &str) -> bool {
    matches!(
        provider_type,
        "openai" | "openai_chatcompletions" | "openai_responses"
    ) || catalog::find(provider_type).is_some_and(|a| a.api_type == "openai")
}

fn is_openai_dialect(t: &str) -> bool {
    matches!(t, "openai" | "openai_chatcompletions" | "openai_responses")
}

/// Custom provider beats catalog alias; the input is never mutated.
pub fn apply_provider_defaults(cfg: &ModelConfig, custom: Option<&Providers>) -> ModelConfig {
    let mut out = cfg.clone();
    if let Some(pc) = custom.and_then(|c| c.get(&cfg.provider)) {
        tracing::debug!(provider = %cfg.provider, model = %cfg.model, base_url = %pc.base_url, "Applying custom provider defaults");
        merge_from_provider_config(&mut out, pc);
        if !pc.provider.is_empty() {
            out.provider = canonical_provider_id(&out.provider).to_string();
        }
        apply_model_defaults(&mut out);
        return out;
    }
    out.provider = canonical_provider_id(&out.provider).to_string();
    if let Some(alias) = catalog::find(&out.provider) {
        apply_catalog_defaults(&mut out, alias);
    }
    apply_model_defaults(&mut out);
    out
}

fn set_if_none<T: Clone>(dst: &mut Option<T>, src: &Option<T>) {
    if dst.is_none() {
        dst.clone_from(src);
    }
}

pub(crate) fn set_provider_opt_if_absent(cfg: &mut ModelConfig, key: &str, value: Value) {
    cfg.opts_mut().entry(key.to_string()).or_insert(value);
}

/// Model fields win; provider fields fill only unset ones.
pub(crate) fn merge_from_provider_config(dst: &mut ModelConfig, src: &ProviderConfig) {
    if !src.provider.is_empty() {
        dst.provider.clone_from(&src.provider);
    }
    if dst.base_url.is_empty() {
        dst.base_url.clone_from(&src.base_url);
    }
    if dst.token_key.is_empty() {
        dst.token_key.clone_from(&src.token_key);
    }
    if !src.unload_api.is_empty() {
        set_provider_opt_if_absent(dst, "unload_api", Value::String(src.unload_api.clone()));
    }
    set_if_none(&mut dst.temperature, &src.temperature);
    set_if_none(&mut dst.max_tokens, &src.max_tokens);
    set_if_none(&mut dst.top_p, &src.top_p);
    set_if_none(&mut dst.frequency_penalty, &src.frequency_penalty);
    set_if_none(&mut dst.presence_penalty, &src.presence_penalty);
    set_if_none(&mut dst.parallel_tool_calls, &src.parallel_tool_calls);
    set_if_none(&mut dst.track_usage, &src.track_usage);
    set_if_none(&mut dst.thinking_budget, &src.thinking_budget);
    set_if_none(&mut dst.task_budget, &src.task_budget);
    set_if_none(&mut dst.auth, &src.auth);
    for (k, v) in &src.provider_opts {
        set_provider_opt_if_absent(dst, k, v.clone());
    }
    if !src.api_type.is_empty() {
        set_provider_opt_if_absent(dst, "api_type", Value::String(src.api_type.clone()));
    } else if is_openai_compatible_provider(resolve_effective_provider(src)) {
        let t = default_openai_api_type(&dst.model);
        set_provider_opt_if_absent(dst, "api_type", Value::String(t.into()));
    }
}

pub(crate) fn apply_catalog_defaults(dst: &mut ModelConfig, alias: &catalog::Provider) {
    let api_type_set = dst.opt_str("api_type").is_some_and(|t| !t.is_empty());
    let unauthenticated_endpoint =
        !dst.base_url.is_empty() && api_type_set && alias.api_type == "openai";
    // Native SDKs resolve endpoint env overrides before their own defaults.
    let sdk_endpoint = alias.name == alias.api_type
        && matches!(alias.api_type.as_str(), "openai" | "anthropic" | "google");
    if dst.base_url.is_empty() && !sdk_endpoint {
        dst.base_url.clone_from(&alias.base_url);
    }
    if dst.token_key.is_empty() && !unauthenticated_endpoint && alias.api_type != "google" {
        if let Some(k) = alias.token_env_vars.first() {
            dst.token_key.clone_from(k);
        }
    }
}

/// Thinking defaults policy (see Go doc on `applyModelDefaults`).
pub(crate) fn apply_model_defaults(cfg: &mut ModelConfig) {
    let provider_type = resolve_provider_type(cfg);
    if budget_is_disabled(cfg.thinking_budget.as_ref()) {
        if preserves_none_effort(cfg, &provider_type) {
            tracing::debug!(provider = %cfg.provider, model = %cfg.model, "Preserving explicit none reasoning effort");
            return;
        }
        cfg.thinking_budget = None;
        tracing::debug!(provider = %cfg.provider, model = %cfg.model, "Thinking explicitly disabled");
        return;
    }
    if cfg.thinking_budget.is_some() {
        ensure_interleaved_thinking(cfg, &provider_type);
        return;
    }
    if is_openai_dialect(&provider_type) && modelinfo::always_reasons(&cfg.model) {
        cfg.thinking_budget = Some(ThinkingBudget::effort("medium"));
        tracing::debug!(provider = %cfg.provider, model = %cfg.model, "Applied default thinking for thinking-only OpenAI model");
    }
}

fn preserves_none_effort(cfg: &ModelConfig, provider_type: &str) -> bool {
    let Some(b) = &cfg.thinking_budget else {
        return false;
    };
    if !b.effort.eq_ignore_ascii_case("none") {
        return false;
    }
    is_openai_dialect(provider_type)
        && is_openai_vendor(cfg)
        && modelinfo::openai_supports_none_effort(&cfg.model)
}

/// Genuine OpenAI vendor, as opposed to an OpenAI-wire-compatible other vendor.
pub(crate) fn is_openai_vendor(cfg: &ModelConfig) -> bool {
    modelinfo::is_openai_vendor(&cfg.provider, &cfg.model)
        || is_unrecognized_openai_protocol_provider(cfg)
}

fn is_unrecognized_openai_protocol_provider(cfg: &ModelConfig) -> bool {
    catalog::find(&cfg.provider).is_none() && is_openai_dialect(&resolve_provider_type(cfg))
}

fn ensure_interleaved_thinking(cfg: &mut ModelConfig, provider_type: &str) {
    let needs = match provider_type {
        "anthropic" => true,
        "amazon-bedrock" => modelinfo::is_bedrock_claude_id(&cfg.model),
        _ => false,
    };
    if needs && cfg.opt("interleaved_thinking").is_none() {
        cfg.opts_mut()
            .insert("interleaved_thinking".into(), Value::Bool(true));
        tracing::debug!(provider = %cfg.provider, model = %cfg.model, "Auto-enabled interleaved_thinking");
    }
}

/// `expandModelConfigEnv`: substitutes `${env.X}` in model/base_url.
pub async fn expand_model_config_env(
    cfg: &mut ModelConfig,
    env: &dyn environment::Provider,
) -> Result<(), String> {
    cfg.expand_env_with(env).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mc(provider: &str, model: &str) -> ModelConfig {
        ModelConfig::new(provider, model)
    }
    fn opts(v: Value) -> crate::config::ProviderOpts {
        v.as_object().unwrap().clone().into_iter().collect()
    }
    fn with_opts(mut m: ModelConfig, v: Value) -> ModelConfig {
        m.provider_opts = opts(v);
        m
    }
    fn with_budget(mut m: ModelConfig, b: ThinkingBudget) -> ModelConfig {
        m.thinking_budget = Some(b);
        m
    }

    #[test]
    fn merge_from_provider_config_fields() {
        let mut d = mc("my_alias", "");
        merge_from_provider_config(
            &mut d,
            &ProviderConfig {
                provider: "anthropic".into(),
                ..Default::default()
            },
        );
        assert_eq!(d.provider, "anthropic");

        let mut d = mc("openai", "");
        merge_from_provider_config(&mut d, &ProviderConfig::default());
        assert_eq!(d.provider, "openai");

        let mut d = ModelConfig::default();
        let src = ProviderConfig {
            base_url: "https://api.example.com".into(),
            token_key: "MY_KEY".into(),
            temperature: Some(0.5),
            max_tokens: Some(1024),
            top_p: Some(0.95),
            frequency_penalty: Some(0.2),
            presence_penalty: Some(0.3),
            parallel_tool_calls: Some(true),
            track_usage: Some(true),
            thinking_budget: Some(ThinkingBudget::tokens(4096)),
            task_budget: Some(crate::config::TaskBudget {
                total: 200000,
                ..Default::default()
            }),
            ..Default::default()
        };
        merge_from_provider_config(&mut d, &src);
        assert_eq!(d.base_url, "https://api.example.com");
        assert_eq!(d.token_key, "MY_KEY");
        assert_eq!(
            (
                d.temperature,
                d.max_tokens,
                d.top_p,
                d.frequency_penalty,
                d.presence_penalty
            ),
            (Some(0.5), Some(1024), Some(0.95), Some(0.2), Some(0.3))
        );
        assert_eq!(
            (d.parallel_tool_calls, d.track_usage),
            (Some(true), Some(true))
        );
        assert_eq!(d.thinking_budget, Some(ThinkingBudget::tokens(4096)));
        assert_eq!(d.task_budget.as_ref().map(|t| t.total), Some(200000));

        let mut d = ModelConfig {
            base_url: "https://override".into(),
            token_key: "OVERRIDE".into(),
            temperature: Some(0.9),
            ..Default::default()
        };
        merge_from_provider_config(
            &mut d,
            &ProviderConfig {
                base_url: "https://default".into(),
                token_key: "DEFAULT".into(),
                temperature: Some(0.1),
                ..Default::default()
            },
        );
        assert_eq!(
            (d.base_url.as_str(), d.token_key.as_str(), d.temperature),
            ("https://override", "OVERRIDE", Some(0.9))
        );
    }

    #[test]
    fn merge_provider_opts_and_api_type() {
        let mut d = with_opts(ModelConfig::default(), json!({"shared": "from_model"}));
        merge_from_provider_config(
            &mut d,
            &ProviderConfig {
                provider_opts: opts(json!({"shared": "from_provider", "extra": 42})),
                ..Default::default()
            },
        );
        assert_eq!(d.opt("shared"), Some(&json!("from_model")));
        assert_eq!(d.opt("extra"), Some(&json!(42)));

        let mut d = ModelConfig::default();
        merge_from_provider_config(
            &mut d,
            &ProviderConfig {
                unload_api: "/engines/_unload".into(),
                ..Default::default()
            },
        );
        assert_eq!(d.opt_str("unload_api"), Some("/engines/_unload"));

        let mut d = with_opts(ModelConfig::default(), json!({"unload_api": "/custom"}));
        merge_from_provider_config(
            &mut d,
            &ProviderConfig {
                unload_api: "/engines/_unload".into(),
                ..Default::default()
            },
        );
        assert_eq!(d.opt_str("unload_api"), Some("/custom"));

        let mut d = ModelConfig::default();
        merge_from_provider_config(
            &mut d,
            &ProviderConfig {
                provider: "anthropic".into(),
                ..Default::default()
            },
        );
        assert!(d.opt("unload_api").is_none());
        assert!(
            d.opt("api_type").is_none(),
            "non-OpenAI provider does not get a default api_type"
        );

        let mut d = ModelConfig::default();
        merge_from_provider_config(
            &mut d,
            &ProviderConfig {
                api_type: "openai_responses".into(),
                ..Default::default()
            },
        );
        assert_eq!(d.opt_str("api_type"), Some("openai_responses"));

        let mut d = ModelConfig::default();
        merge_from_provider_config(
            &mut d,
            &ProviderConfig {
                provider: "openai".into(),
                ..Default::default()
            },
        );
        assert_eq!(d.opt_str("api_type"), Some("openai_chatcompletions"));

        let mut d = mc("", "gpt-5");
        merge_from_provider_config(&mut d, &ProviderConfig::default());
        assert_eq!(
            d.opt_str("api_type"),
            Some("openai_responses"),
            "Responses-only models default to openai_responses (#2303)"
        );

        let mut d = with_opts(
            ModelConfig::default(),
            json!({"api_type": "openai_responses"}),
        );
        merge_from_provider_config(
            &mut d,
            &ProviderConfig {
                api_type: "openai_chatcompletions".into(),
                ..Default::default()
            },
        );
        assert_eq!(d.opt_str("api_type"), Some("openai_responses"));
    }

    #[test]
    fn apply_catalog_defaults_cases() {
        let alias = |base: &str, keys: &[&str]| catalog::Provider {
            base_url: base.into(),
            token_env_vars: keys.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        let google = catalog::lookup("google");
        let cases: Vec<(&str, ModelConfig, catalog::Provider, &str, &str)> = vec![
            (
                "fills empty",
                ModelConfig::default(),
                alias("https://api.example.com", &["X_KEY"]),
                "https://api.example.com",
                "X_KEY",
            ),
            (
                "google defers",
                ModelConfig::default(),
                google.clone(),
                "",
                "",
            ),
            (
                "google explicit endpoint",
                ModelConfig {
                    base_url: "https://override".into(),
                    ..Default::default()
                },
                google.clone(),
                "https://override",
                "",
            ),
            (
                "google explicit catalog endpoint",
                ModelConfig {
                    base_url: google.base_url.clone(),
                    ..Default::default()
                },
                google.clone(),
                &google.base_url,
                "",
            ),
            (
                "preserves base",
                ModelConfig {
                    base_url: "https://override".into(),
                    ..Default::default()
                },
                alias("https://default", &["X_KEY"]),
                "https://override",
                "X_KEY",
            ),
            (
                "preserves token",
                ModelConfig {
                    token_key: "OVERRIDE".into(),
                    ..Default::default()
                },
                alias("https://default", &["DEFAULT"]),
                "https://default",
                "OVERRIDE",
            ),
            (
                "only base",
                ModelConfig::default(),
                alias("http://localhost:11434/v1", &[]),
                "http://localhost:11434/v1",
                "",
            ),
            (
                "only token",
                ModelConfig::default(),
                alias("", &["AZURE_API_KEY"]),
                "",
                "AZURE_API_KEY",
            ),
        ];
        for (name, mut dst, a, base, tok) in cases {
            apply_catalog_defaults(&mut dst, &a);
            assert_eq!(
                (dst.base_url.as_str(), dst.token_key.as_str()),
                (base, tok),
                "{name}"
            );
        }
    }

    #[test]
    fn set_provider_opt_if_absent_cases() {
        let mut c = ModelConfig::default();
        set_provider_opt_if_absent(&mut c, "k", json!("v"));
        assert_eq!(c.opt("k"), Some(&json!("v")));
        set_provider_opt_if_absent(&mut c, "k", json!("new"));
        assert_eq!(c.opt("k"), Some(&json!("v")));
        set_provider_opt_if_absent(&mut c, "b", json!(2));
        assert_eq!(c.opt("b"), Some(&json!(2)));
    }

    #[test]
    fn alias_fallback_does_not_mutate_input() {
        let cfg = mc("mistral", "mistral-large-latest");
        let got = apply_provider_defaults(&cfg, None);
        assert_eq!(got.base_url, "https://api.mistral.ai/v1");
        assert_eq!(got.token_key, "MISTRAL_API_KEY");
        assert!(cfg.base_url.is_empty() && cfg.token_key.is_empty());
    }

    #[test]
    fn no_thinking_sentinel_blocks_provider_budget() {
        let cfg = with_budget(
            mc("anthropic", "claude-haiku-4-5-20251001"),
            ThinkingBudget::effort("none"),
        );
        let mut custom = Providers::new();
        custom.insert(
            "anthropic".into(),
            ProviderConfig {
                provider: "anthropic".into(),
                thinking_budget: Some(ThinkingBudget::tokens(5000)),
                ..Default::default()
            },
        );
        assert_eq!(
            apply_provider_defaults(&cfg, Some(&custom)).thinking_budget,
            None
        );
    }

    #[test]
    fn apply_model_defaults_table() {
        let none = || ThinkingBudget::effort("none");
        let rows: Vec<(&str, ModelConfig, Option<ThinkingBudget>, Option<bool>)> = vec![
            ("openai/gpt-4o", mc("openai", "gpt-4o"), None, None),
            ("openai/gpt-5", mc("openai", "gpt-5"), None, None),
            (
                "o3-mini default",
                mc("openai", "o3-mini"),
                Some(ThinkingBudget::effort("medium")),
                None,
            ),
            (
                "o1 default",
                mc("openai", "o1"),
                Some(ThinkingBudget::effort("medium")),
                None,
            ),
            (
                "o4-mini default",
                mc("openai", "o4-mini"),
                Some(ThinkingBudget::effort("medium")),
                None,
            ),
            (
                "o3-mini explicit",
                with_budget(mc("openai", "o3-mini"), ThinkingBudget::effort("high")),
                Some(ThinkingBudget::effort("high")),
                None,
            ),
            (
                "gpt-4o explicit",
                with_budget(mc("openai", "gpt-4o"), ThinkingBudget::effort("high")),
                Some(ThinkingBudget::effort("high")),
                None,
            ),
            ("mistral", mc("mistral", "mistral-large-latest"), None, None),
            ("xai", mc("xai", "grok-2"), None, None),
            (
                "xai none",
                with_budget(mc("xai", "gpt-5.6"), none()),
                None,
                None,
            ),
            (
                "mistral none",
                with_budget(mc("mistral", "gpt-5.6-sol"), none()),
                None,
                None,
            ),
            (
                "azure none",
                with_budget(mc("azure", "gpt-5.6"), none()),
                Some(none()),
                None,
            ),
            (
                "chatgpt none",
                with_budget(mc("chatgpt", "gpt-5.6"), none()),
                Some(none()),
                None,
            ),
            (
                "vercel qualified none",
                with_budget(mc("vercel", "openai/gpt-5.6-sol"), none()),
                Some(none()),
                None,
            ),
            (
                "vercel unqualified none",
                with_budget(mc("vercel", "gpt-5.6"), none()),
                None,
                None,
            ),
            (
                "custom chat",
                with_opts(
                    mc("custom", "custom-model"),
                    json!({"api_type": "openai_chatcompletions"}),
                ),
                None,
                None,
            ),
            (
                "anthropic",
                mc("anthropic", "claude-sonnet-4-0"),
                None,
                None,
            ),
            (
                "anthropic tokens",
                with_budget(
                    mc("anthropic", "claude-sonnet-4-0"),
                    ThinkingBudget::tokens(16384),
                ),
                Some(ThinkingBudget::tokens(16384)),
                Some(true),
            ),
            (
                "anthropic adaptive",
                with_budget(
                    mc("anthropic", "claude-opus-4-6"),
                    ThinkingBudget::effort("adaptive"),
                ),
                Some(ThinkingBudget::effort("adaptive")),
                Some(true),
            ),
            (
                "anthropic explicit interleaved false",
                with_opts(
                    with_budget(
                        mc("anthropic", "claude-sonnet-4-0"),
                        ThinkingBudget::tokens(8192),
                    ),
                    json!({"interleaved_thinking": false}),
                ),
                Some(ThinkingBudget::tokens(8192)),
                Some(false),
            ),
            ("gemini-2.5", mc("google", "gemini-2.5-flash"), None, None),
            ("gemini-3", mc("google", "gemini-3-pro"), None, None),
            (
                "google explicit",
                with_budget(
                    mc("google", "gemini-2.5-flash"),
                    ThinkingBudget::tokens(8192),
                ),
                Some(ThinkingBudget::tokens(8192)),
                None,
            ),
            (
                "bedrock claude",
                mc("amazon-bedrock", "anthropic.claude-3-sonnet"),
                None,
                None,
            ),
            (
                "bedrock global claude",
                mc("amazon-bedrock", "global.anthropic.claude-sonnet-4-6"),
                None,
                None,
            ),
            (
                "bedrock claude explicit",
                with_budget(
                    mc("amazon-bedrock", "anthropic.claude-3-sonnet"),
                    ThinkingBudget::tokens(8192),
                ),
                Some(ThinkingBudget::tokens(8192)),
                Some(true),
            ),
            (
                "bedrock non-claude",
                mc("amazon-bedrock", "amazon.titan-text-express-v1"),
                None,
                None,
            ),
            (
                "budget 0",
                with_budget(
                    mc("anthropic", "claude-sonnet-4-0"),
                    ThinkingBudget::tokens(0),
                ),
                None,
                None,
            ),
            (
                "none gpt-4o",
                with_budget(mc("openai", "gpt-4o"), none()),
                None,
                None,
            ),
            (
                "none gpt-5.2",
                with_budget(mc("openai", "gpt-5.2"), none()),
                None,
                None,
            ),
            (
                "anthropic none",
                with_budget(mc("anthropic", "gpt-5.6"), none()),
                None,
                None,
            ),
            (
                "gpt-5.6 none",
                with_budget(mc("openai", "gpt-5.6"), none()),
                Some(none()),
                None,
            ),
            (
                "gpt-5.6-sol NONE",
                with_budget(mc("openai", "gpt-5.6-sol"), ThinkingBudget::effort("NONE")),
                Some(ThinkingBudget::effort("NONE")),
                None,
            ),
            (
                "custom responses none",
                with_opts(
                    with_budget(mc("custom", "gpt-5.6-terra"), none()),
                    json!({"api_type": "openai_responses"}),
                ),
                Some(none()),
                None,
            ),
            (
                "gpt-5.6 tokens 0",
                with_budget(mc("openai", "gpt-5.6"), ThinkingBudget::tokens(0)),
                None,
                None,
            ),
            ("unknown", mc("unknown", "some-model"), None, None),
            ("dmr", mc("dmr", "ai/llama3.2"), None, None),
        ];
        for (name, mut cfg, want_budget, want_interleaved) in rows {
            apply_model_defaults(&mut cfg);
            assert_eq!(cfg.thinking_budget, want_budget, "{name}");
            assert_eq!(
                cfg.opt("interleaved_thinking").and_then(Value::as_bool),
                want_interleaved,
                "{name}"
            );
        }
    }

    #[test]
    fn apply_provider_defaults_inherits_auth() {
        let mut custom = Providers::new();
        custom.insert(
            "corp".into(),
            ProviderConfig {
                provider: "anthropic".into(),
                auth: Some(crate::config::AuthConfig {
                    r#type: "workload_identity_federation".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        let got = apply_provider_defaults(&mc("corp", "claude-sonnet-5"), Some(&custom));
        assert_eq!(got.provider, "anthropic");
        assert_eq!(
            got.auth.as_ref().map(|a| a.r#type.as_str()),
            Some("workload_identity_federation")
        );
        let mut own = mc("corp", "claude-sonnet-5");
        own.auth = Some(crate::config::AuthConfig {
            r#type: "model".into(),
            ..Default::default()
        });
        assert_eq!(
            apply_provider_defaults(&own, Some(&custom))
                .auth
                .unwrap()
                .r#type,
            "model"
        );
    }

    #[test]
    fn resolve_effective_provider_and_compat() {
        assert_eq!(
            resolve_effective_provider(&ProviderConfig::default()),
            "openai"
        );
        assert_eq!(
            resolve_effective_provider(&ProviderConfig {
                provider: "anthropic".into(),
                ..Default::default()
            }),
            "anthropic"
        );
        for (t, want) in [
            ("openai", true),
            ("openai_chatcompletions", true),
            ("openai_responses", true),
            ("mistral", true),
            ("ollama", true),
            ("anthropic", false),
            ("google", false),
            ("dmr", false),
            ("unknown", false),
        ] {
            assert_eq!(is_openai_compatible_provider(t), want, "{t}");
        }
    }

    #[test]
    fn resolve_provider_type_priority() {
        assert_eq!(
            resolve_provider_type(&with_opts(
                mc("mistral", "m"),
                json!({"api_type": "openai_responses"})
            )),
            "openai_responses"
        );
        assert_eq!(resolve_provider_type(&mc("mistral", "m")), "openai");
        assert_eq!(resolve_provider_type(&mc("dmr", "m")), "dmr");
        assert_eq!(resolve_provider_type(&mc("bogus", "m")), "bogus");
        assert_eq!(resolve_type(&mc("fireworks", "m"), None), "openai");
    }
}
