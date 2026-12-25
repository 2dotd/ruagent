//! Port of the `CheckRequiredEnvVars*` tests in `config_test.go` and of
//! `gather_alias_env_test.go`, `gather_auth_test.go`, `gather_mcp_env_test.go`,
//! `gather_vertex_test.go` (the `AvailableProviders` half of the vertex test
//! belongs to auto.go). Configs are written as YAML for brevity.

use std::sync::Arc;

use ruagent_platform::environment::{MapEnvProvider, NoEnvProvider};

use super::*;
use crate::config::{load, new_file_source, LoadOptions};

fn ctx() -> Context {
    Context::background()
}

fn cfg(yaml: &str) -> latest::Config {
    latest::parse(yaml.as_bytes()).unwrap()
}

fn no_env() -> DynProvider {
    Arc::new(NoEnvProvider::new())
}

fn env(pairs: &[(&str, &str)]) -> DynProvider {
    Arc::new(MapEnvProvider::new(pairs.iter().copied()))
}

fn jwt() -> DynProvider {
    env(&[(DOCKER_DESKTOP_TOKEN_ENV, "some-jwt-token")])
}

fn missing(r: Result<()>) -> Vec<String> {
    match r {
        Err(Error::RequiredEnv(e)) => {
            assert!(e.missing_model_credentials, "model credentials must offer the local-model hint");
            e.missing
        }
        Err(e) => panic!("unexpected error {e}"),
        Ok(()) => Vec::new(),
    }
}

#[tokio::test]
async fn test_check_required_env_vars_credential_free_catalog_provider() {
    let c = cfg("models:\n  local:\n    provider: ollama\n    model: llama3\nagents:\n  root:\n    model: local\n");
    assert!(gather_env_vars_for_models(&ctx(), &c, &no_env()).await.is_empty());
    check_required_env_vars(&ctx(), &c, "", &no_env(), &[]).await.unwrap();
}

#[tokio::test]
async fn test_check_required_env_vars() {
    for (file, want) in [
        ("openai_inline.yaml", vec!["OPENAI_API_KEY"]),
        ("anthropic_inline.yaml", vec!["ANTHROPIC_API_KEY"]),
        ("google_inline.yaml", vec!["GOOGLE_API_KEY"]),
        ("mistral_inline.yaml", vec!["MISTRAL_API_KEY"]),
        ("dmr_inline.yaml", vec![]),
        ("openai_model.yaml", vec!["OPENAI_API_KEY"]),
        ("anthropic_model.yaml", vec!["ANTHROPIC_API_KEY"]),
        ("google_model.yaml", vec!["GOOGLE_API_KEY"]),
        ("mistral_model.yaml", vec!["MISTRAL_API_KEY"]),
        ("dmr_model.yaml", vec![]),
        ("all.yaml", vec!["ANTHROPIC_API_KEY", "GOOGLE_API_KEY", "MISTRAL_API_KEY", "OPENAI_API_KEY"]),
        ("openai_and_unused_mistral_model.yaml", vec!["OPENAI_API_KEY"]),
    ] {
        let src = new_file_source(format!("testdata/env/{file}"));
        let c = load(&ctx(), &*src, LoadOptions::new().with_versions(Some(ruagent_config::legacy::register)))
            .await
            .unwrap_or_else(|e| panic!("{file}: {e}"));
        let got = missing(check_required_env_vars(&ctx(), &c, "", &no_env(), &[]).await);
        assert_eq!(got, want, "{file}");
    }
}

#[tokio::test]
async fn test_check_required_env_vars_with_model_gateway() {
    let src = new_file_source("testdata/env/all.yaml");
    let c = load(&ctx(), &*src, LoadOptions::new().with_versions(Some(ruagent_config::legacy::register)))
        .await
        .unwrap();
    check_required_env_vars(&ctx(), &c, "https://models.docker.com", &jwt(), &[]).await.unwrap();
    let err = check_required_env_vars(&ctx(), &c, "https://models.docker.com", &no_env(), &[]).await.unwrap_err();
    assert!(err.to_string().contains("sign in Docker Desktop"), "{err}");
    for gw in ["https://my-gateway.example.com", "http://localhost:8080"] {
        check_required_env_vars(&ctx(), &c, gw, &no_env(), &[]).await.unwrap();
    }
    check_required_env_vars(&ctx(), &c, "http://localhost:8080", &jwt(), &[]).await.unwrap();
}

#[tokio::test]
async fn test_check_required_env_vars_bypass_models_gateway() {
    let c = cfg("models:\n  direct:\n    provider: anthropic\n    model: claude-sonnet-5-5\n    bypass_models_gateway: true\nagents:\n  root:\n    model: direct\n");
    let got = missing(check_required_env_vars(&ctx(), &c, "https://models.docker.com", &jwt(), &[]).await);
    assert_eq!(got, ["ANTHROPIC_API_KEY"]);
}

/// Go `TestCheckRequiredEnvVars_BypassModelsGatewayRouting` (config_test.go):
/// a bypass flag on a router propagates to its routed children.
/// Go `TestGatherEnvVarsForModels_CompactionModel` (compaction_test.go):
/// compaction models (agent-, model- and provider-level) add their env vars.
#[tokio::test]
async fn test_gather_env_vars_for_models_compaction_model() {
    // inline agent-level compaction model
    let c = cfg("models:\n  primary:\n    provider: anthropic\n    model: claude-sonnet-5-5\nagents:\n  root:\n    model: primary\n    compaction_model: openai/gpt-4o-mini\n");
    assert_eq!(gather_env_vars_for_models(&ctx(), &c, &no_env()).await, ["ANTHROPIC_API_KEY", "OPENAI_API_KEY"], "inline agent-level");

    // named model-level compaction model
    let c = cfg("models:\n  primary:\n    provider: anthropic\n    model: claude-sonnet-5-5\n    compaction_model: fast\n  fast:\n    provider: openai\n    model: gpt-4o-mini\nagents:\n  root:\n    model: primary\n");
    assert_eq!(gather_env_vars_for_models(&ctx(), &c, &no_env()).await, ["ANTHROPIC_API_KEY", "OPENAI_API_KEY"], "named model-level");

    // provider-level compaction model default
    let c = cfg("providers:\n  corp:\n    provider: anthropic\n    compaction_model: openai/gpt-4o-mini\nmodels:\n  primary:\n    provider: corp\n    model: claude-sonnet-5-5\nagents:\n  root:\n    model: primary\n");
    assert_eq!(gather_env_vars_for_models(&ctx(), &c, &no_env()).await, ["ANTHROPIC_API_KEY", "OPENAI_API_KEY"], "provider-level default");
}

#[tokio::test]
async fn test_check_required_env_vars_bypass_models_gateway_routing() {
    // The router bypasses, so both the fallback (anthropic) and the routed
    // target (openai) dial directly and need their own credentials.
    let c = cfg("models:\n  router:\n    provider: anthropic\n    model: claude-sonnet-5-5\n    bypass_models_gateway: true\n    routing:\n      - model: openai/gpt-5\n        examples: [code]\nagents:\n  root:\n    model: router\n");
    let got = missing(check_required_env_vars(&ctx(), &c, "https://models.docker.com", &jwt(), &[]).await);
    assert_eq!(got, ["ANTHROPIC_API_KEY", "OPENAI_API_KEY"]);

    // The router and its fallback go through the gateway; only the routed
    // bypass child needs direct credentials.
    let c = cfg("models:\n  router:\n    provider: anthropic\n    model: claude-sonnet-5-5\n    routing:\n      - model: direct\n        examples: [code]\n  direct:\n    provider: openai\n    model: gpt-5\n    bypass_models_gateway: true\nagents:\n  root:\n    model: router\n");
    let got = missing(check_required_env_vars(&ctx(), &c, "https://models.docker.com", &jwt(), &[]).await);
    assert_eq!(got, ["OPENAI_API_KEY"]);
}

#[tokio::test]
async fn test_check_required_env_vars_custom_base_url_implies_bypass() {
    let gw = "https://models.docker.com";
    let c = cfg("models:\n  proxied:\n    provider: openai\n    model: gpt-4o\n    base_url: https://proxy.example.com/v1\n    token_key: PROXY_KEY\nagents:\n  root:\n    model: proxied\n");
    assert_eq!(missing(check_required_env_vars(&ctx(), &c, gw, &jwt(), &[]).await), ["PROXY_KEY"]);

    let c = cfg("providers:\n  my_endpoint:\n    base_url: https://llm.internal.example.com/v1\n    token_key: MY_TOKEN\nmodels:\n  custom:\n    provider: my_endpoint\n    model: llama-3\nagents:\n  root:\n    model: custom\n");
    assert_eq!(missing(check_required_env_vars(&ctx(), &c, gw, &jwt(), &[]).await), ["MY_TOKEN"]);

    let c = cfg("models:\n  routed:\n    provider: anthropic\n    model: claude-sonnet-5-5\nagents:\n  root:\n    model: routed\n");
    check_required_env_vars(&ctx(), &c, gw, &jwt(), &[]).await.unwrap();

    // A router's fallback is rebuilt from "provider/model", dropping the
    // router-level base_url, so the subtree still uses the gateway.
    let c = cfg("models:\n  router:\n    provider: anthropic\n    model: claude-sonnet-5-5\n    base_url: https://proxy.example.com/v1\n    token_key: PROXY_KEY\n    routing:\n      - model: openai/gpt-5\n        examples: [code]\nagents:\n  root:\n    model: router\n");
    check_required_env_vars(&ctx(), &c, gw, &jwt(), &[]).await.unwrap();

    // The custom provider name survives the rebuild.
    let c = cfg("providers:\n  my_endpoint:\n    base_url: https://llm.internal.example.com/v1\n    token_key: MY_TOKEN\nmodels:\n  router:\n    provider: my_endpoint\n    model: llama-3\n    routing:\n      - model: openai/gpt-5\n        examples: [code]\nagents:\n  root:\n    model: router\n");
    assert_eq!(missing(check_required_env_vars(&ctx(), &c, gw, &jwt(), &[]).await), ["MY_TOKEN"]);
}

#[tokio::test]
async fn test_gather_env_vars_for_models_templated_alias_base_url() {
    for (provider, want) in [
        ("cloudflare-workers-ai", vec!["CLOUDFLARE_API_TOKEN", "CLOUDFLARE_ACCOUNT_ID"]),
        ("cloudflare-ai-gateway", vec!["CLOUDFLARE_API_TOKEN", "CLOUDFLARE_ACCOUNT_ID", "CLOUDFLARE_GATEWAY_ID"]),
    ] {
        let c = cfg(&format!("models:\n  m:\n    provider: {provider}\n    model: some-model\nagents:\n  a:\n    model: m\n"));
        let got = gather_env_vars_for_models(&ctx(), &c, &no_env()).await;
        for w in want {
            assert!(got.contains(&w.to_string()), "{provider}: {w} not in {got:?}");
        }
    }
}

#[tokio::test]
async fn test_gather_env_vars_for_models_github_copilot_accepts_gh_token() {
    let c = cfg("models:\n  m:\n    provider: github-copilot\n    model: gpt-4.1\nagents:\n  a:\n    model: m\n");
    let got = gather_env_vars_for_models(&ctx(), &c, &env(&[("GH_TOKEN", "gh-token")])).await;
    assert!(got.contains(&"GH_TOKEN".to_string()), "{got:?}");
    assert!(!got.contains(&"GITHUB_TOKEN".to_string()), "{got:?}");
}

const WIF: &str = "    auth:\n      type: workload_identity_federation\n      workload_identity_federation:\n        federation_rule_id: fdrl_abc\n        organization_id: org\n        identity_token:\n";

#[tokio::test]
async fn test_gather_env_vars_for_models_wif_auth() {
    let model = |token: &str| format!("models:\n  claude:\n    provider: anthropic\n    model: claude-x\n{WIF}{token}agents:\n  a:\n    model: claude\n");
    let cases: Vec<(&str, String, Vec<&str>, Vec<&str>)> = vec![
        ("model-level WIF skips ANTHROPIC_API_KEY and surfaces env source", model("          env: OIDC_ID_TOKEN\n"), vec!["OIDC_ID_TOKEN"], vec!["ANTHROPIC_API_KEY"]),
        (
            "URL source with header expansion surfaces ${VAR} references",
            model("          url: \"${ACTIONS_ID_TOKEN_REQUEST_URL}&audience=https://api.anthropic.com\"\n          headers:\n            Authorization: \"bearer ${ACTIONS_ID_TOKEN_REQUEST_TOKEN}\"\n          response_field: value\n"),
            vec!["ACTIONS_ID_TOKEN_REQUEST_URL", "ACTIONS_ID_TOKEN_REQUEST_TOKEN"],
            vec!["ANTHROPIC_API_KEY"],
        ),
        (
            "provider-level WIF is inherited by models that don't override",
            format!("providers:\n  claude:\n    provider: anthropic\n{WIF}          file: /var/run/secrets/anthropic/token\nmodels:\n  claude:\n    provider: claude\n    model: claude-x\nagents:\n  a:\n    model: claude\n"),
            vec![],
            vec!["ANTHROPIC_API_KEY"],
        ),
        ("file source has no env var dependency", model("          file: /tmp/token\n"), vec![], vec!["ANTHROPIC_API_KEY"]),
        ("no auth still requires ANTHROPIC_API_KEY", "models:\n  claude:\n    provider: anthropic\n    model: claude-x\nagents:\n  a:\n    model: claude\n".into(), vec!["ANTHROPIC_API_KEY"], vec![]),
    ];
    for (name, yaml, present, absent) in cases {
        let got = gather_env_vars_for_models(&ctx(), &cfg(&yaml), &no_env()).await;
        for p in present {
            assert!(got.contains(&p.to_string()), "{name}: {p} not in {got:?}");
        }
        for a in absent {
            assert!(!got.contains(&a.to_string()), "{name}: {a} in {got:?}");
        }
    }
}

#[tokio::test]
async fn test_deferred_chatgpt_auth_requires_explicit_token_keys() {
    for (name, model_key, provider_key, required) in [
        ("stored login", "", "", ""),
        ("canonical stored login key", "", "CHATGPT_OAUTH_TOKEN", ""),
        ("model key", "MODEL_TOKEN", "PROVIDER_TOKEN", "MODEL_TOKEN"),
        ("inherited key", "", "PROVIDER_TOKEN", "PROVIDER_TOKEN"),
    ] {
        let mut c = latest::Config::default();
        c.agents.push(latest::AgentConfig { name: "agent".into(), model: "chat".into(), ..Default::default() });
        c.models.insert(
            "chat".into(),
            ModelConfig {
                provider: "custom".into(),
                model: "gpt-5.2".into(),
                token_key: model_key.into(),
                base_url: "https://chatgpt.com/backend-api/codex".into(),
                ..Default::default()
            },
        );
        c.providers.insert(
            "custom".into(),
            ProviderConfig { provider: "chatgpt".into(), token_key: provider_key.into(), ..Default::default() },
        );
        let got = gather_env_vars_for_models_impl(&ctx(), &c, "", &no_env(), true).await.names;
        let want: BTreeSet<String> = if required.is_empty() { BTreeSet::new() } else { BTreeSet::from([required.to_string()]) };
        assert_eq!(got, want, "{name}");
    }
}

#[tokio::test]
async fn test_gather_env_vars_for_tools_expands_toolset_env_like_runtime() {
    let catalog = gateway::Catalog::from([(
        "github-official".to_string(),
        gateway::Server {
            kind: "server".into(),
            secrets: vec![gateway::Secret {
                name: "github.personal_access_token".into(),
                env: "GITHUB_PERSONAL_ACCESS_TOKEN".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
    )]);
    let c0 = gateway::with_loader(&ctx(), gateway::Loader::new_static(catalog));
    for (name, value) in [
        ("canonical JS form", "${env.GITHUB_PERSONAL_ACCESS_TOKEN}"),
        ("shell form", "${GITHUB_PERSONAL_ACCESS_TOKEN}"),
        ("bare form", "$GITHUB_PERSONAL_ACCESS_TOKEN"),
    ] {
        let mut c = latest::Config::default();
        let mut ts = latest::Toolset { r#type: "mcp".into(), r#ref: "docker:github-official".into(), ..Default::default() };
        ts.env.insert("GITHUB_PERSONAL_ACCESS_TOKEN".into(), value.into());
        c.agents.push(latest::AgentConfig { name: "root".into(), toolsets: vec![ts], ..Default::default() });
        let e = env(&[("GITHUB_PERSONAL_ACCESS_TOKEN", "ghp_test")]);
        check_required_env_vars(&c0, &c, "", &e, &[]).await.unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(gather_env_vars_for_tools(&c0, &c).await.unwrap(), ["GITHUB_PERSONAL_ACCESS_TOKEN"], "{name}");
    }
}

#[tokio::test]
#[allow(clippy::type_complexity)]
async fn test_google_vertex_flag() {
    let cases: Vec<(&str, Vec<(&str, &str)>, Option<&str>, bool)> = vec![
        ("unset", vec![], None, false),
        ("empty", vec![("GOOGLE_GENAI_USE_VERTEXAI", "")], None, false),
        ("false", vec![("GOOGLE_GENAI_USE_VERTEXAI", "false")], None, false),
        ("uppercase false", vec![("GOOGLE_GENAI_USE_VERTEXAI", "FALSE")], None, false),
        ("zero", vec![("GOOGLE_GENAI_USE_VERTEXAI", "0")], None, false),
        ("invalid", vec![("GOOGLE_GENAI_USE_VERTEXAI", "invalid")], None, false),
        ("true", vec![("GOOGLE_GENAI_USE_VERTEXAI", "true")], None, true),
        ("uppercase true", vec![("GOOGLE_GENAI_USE_VERTEXAI", "TRUE")], None, true),
        ("one", vec![("GOOGLE_GENAI_USE_VERTEXAI", "1")], None, true),
        ("false with Google key", vec![("GOOGLE_GENAI_USE_VERTEXAI", "false"), ("GOOGLE_API_KEY", "false")], None, false),
        ("false with Gemini key", vec![("GOOGLE_GENAI_USE_VERTEXAI", "false"), ("GEMINI_API_KEY", "false")], None, false),
        ("model garden publisher overrides false", vec![("GOOGLE_GENAI_USE_VERTEXAI", "false")], Some("anthropic"), true),
        ("Google publisher keeps false", vec![("GOOGLE_GENAI_USE_VERTEXAI", "false")], Some("Google"), false),
    ];
    for (name, vars, publisher, vertex) in cases {
        let opts = publisher.map(|p| format!("    provider_opts:\n      publisher: {p}\n")).unwrap_or_default();
        let c = cfg(&format!("models:\n  gemini:\n    provider: google\n    model: gemini-2.5-flash\n{opts}agents:\n  root:\n    model: gemini\n"));
        let gemini = vars.iter().any(|(k, v)| *k == "GEMINI_API_KEY" && !v.is_empty());
        let want: Vec<&str> = if vertex {
            vec!["GOOGLE_CLOUD_LOCATION", "GOOGLE_CLOUD_PROJECT"]
        } else if !gemini {
            vec!["GOOGLE_API_KEY"]
        } else {
            vec![]
        };
        assert_eq!(gather_env_vars_for_models(&ctx(), &c, &env(&vars)).await, want, "{name}");
    }
}

#[test]
fn test_parse_go_bool() {
    for t in ["1", "t", "T", "TRUE", "true", "True"] {
        assert!(parse_go_bool(t), "{t}");
    }
    for f in ["", "0", "false", "yes", "invalid"] {
        assert!(!parse_go_bool(f), "{f}");
    }
}
