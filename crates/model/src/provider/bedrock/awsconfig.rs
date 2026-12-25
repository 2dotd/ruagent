//! Port of `bedrock/awsconfig.go` + `bedrock/awsconfig_js.go`: region
//! resolution, endpoint resolution, and the bearer-only credential gate.
//!
//! Deviation from the Go native build: ruagent has no AWS credential chain
//! (SigV4) in this build, so the `awsconfig_js.go` bearer-only rules apply
//! everywhere — including the wording, which says "in this build" where the
//! Go browser build says "in the browser".

use ruagent_core::{Error, Result};
use serde_json::Value;

use crate::config::{environment, ModelConfig};
use crate::provider::catalog;

/// Go's bedrock-local `getProviderOpt[string]` (warns on mismatch, zero on
/// absent). `providerutil` has no string getter, so this stays bedrock-local
/// to mirror the Go warn behaviour.
pub(crate) fn opt_string(cfg: &ModelConfig, key: &str) -> String {
    match cfg.provider_opts.get(key) {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(v) => {
            tracing::warn!(
                key,
                expected_type = "string",
                actual_type = json_type_name(v),
                value = %v,
                "Bedrock provider_opts type mismatch"
            );
            String::new()
        }
    }
}

/// Go `fmt.Sprintf("%T", v)` for a JSON value, used in mismatch warnings.
pub(crate) fn json_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Go `resolveRegion`: provider_opts.region, then AWS_REGION /
/// AWS_DEFAULT_REGION, defaulting to us-east-1.
pub async fn resolve_region(cfg: &ModelConfig, env: &dyn environment::Provider) -> String {
    let mut region = opt_string(cfg, "region");
    if region.is_empty() {
        region = env.get("AWS_REGION").await.unwrap_or_default();
    }
    if region.is_empty() {
        region = env.get("AWS_DEFAULT_REGION").await.unwrap_or_default();
    }
    if region.is_empty() {
        region = "us-east-1".to_owned();
    }
    region
}

/// Go `awsconfig_js.go` `buildAWSConfig` (the bearer-only build): no shared
/// config files, IMDS or STS to fall back to — a bearer token from the
/// session env is the only credential.
///
/// `token_key` is authoritative when set: an empty value for it does NOT
/// fall back to `AWS_BEARER_TOKEN_BEDROCK`.
pub async fn resolve_bearer_token(
    cfg: &ModelConfig,
    env: &dyn environment::Provider,
) -> Result<String> {
    for key in ["profile", "role_arn"] {
        if !opt_string(cfg, key).is_empty() {
            return Err(Error::Provider(format!(
                "provider_opts.{key} is not supported in this build: only bearer token authentication is available"
            )));
        }
    }
    let token = if !cfg.token_key.is_empty() {
        env.get(&cfg.token_key).await.unwrap_or_default()
    } else {
        env.get("AWS_BEARER_TOKEN_BEDROCK")
            .await
            .unwrap_or_default()
    };
    if token.is_empty() {
        return Err(Error::Provider(
            "amazon-bedrock requires a bearer token (token_key or AWS_BEARER_TOKEN_BEDROCK): the AWS credential chain is not available in this build".into(),
        ));
    }
    Ok(token)
}

/// Go `NewClient` endpoint resolution: the `endpoint_url` provider opt, else
/// `base_url` when it is not the catalog default, else the SDK-derived
/// regional endpoint (the catalog `base_url` template with the region
/// substituted).
pub fn resolve_endpoint(cfg: &ModelConfig, region: &str) -> String {
    let mut endpoint = opt_string(cfg, "endpoint_url");
    if endpoint.is_empty() && !catalog::is_default_endpoint("amazon-bedrock", &cfg.base_url) {
        endpoint = cfg.base_url.clone();
    }
    if endpoint.is_empty() {
        format!("https://bedrock-runtime.{region}.amazonaws.com")
    } else {
        endpoint
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::environment::MapEnvProvider;
    use crate::config::ModelConfigExt;

    fn env(pairs: &[(&str, &str)]) -> MapEnvProvider {
        MapEnvProvider::new(pairs.iter().copied())
    }

    fn no_env() -> MapEnvProvider {
        MapEnvProvider::new(std::iter::empty::<(&str, &str)>())
    }

    fn bedrock_config(opts: serde_json::Value) -> ModelConfig {
        let mut cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-v2");
        cfg.provider_opts = serde_json::from_value(opts).unwrap();
        cfg
    }

    fn no_opts() -> serde_json::Value {
        serde_json::json!({})
    }

    // Go `awsconfig_js_test.go` TestNewClient_JSRequiresBearerToken, adapted
    // to the `resolve_bearer_token` unit (the NewClient-level assertions land
    // with client.rs).
    #[tokio::test]
    async fn test_new_client_js_requires_bearer_token() {
        let err = resolve_bearer_token(&bedrock_config(no_opts()), &no_env())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("requires a bearer token"), "{err}");

        let mut cfg = bedrock_config(no_opts());
        cfg.token_key = "MY_TOKEN".into();
        let e = env(&[("AWS_BEARER_TOKEN_BEDROCK", "ignored")]);
        let err = resolve_bearer_token(&cfg, &e).await.unwrap_err();
        assert!(
            err.to_string().contains("requires a bearer token"),
            "token_key is authoritative when set: {err}"
        );
    }

    // Go `awsconfig_js_test.go` TestNewClient_JSRejectsCredentialChainOptions.
    #[tokio::test]
    async fn test_new_client_js_rejects_credential_chain_options() {
        let e = env(&[("AWS_BEARER_TOKEN_BEDROCK", "token")]);
        for key in ["profile", "role_arn"] {
            let cfg = bedrock_config(serde_json::json!({ key: "x" }));
            let err = resolve_bearer_token(&cfg, &e).await.unwrap_err();
            assert!(
                err.to_string()
                    .contains(&format!("provider_opts.{key} is not supported")),
                "{err}"
            );
        }
    }

    // Rust-new: the region chain and endpoint resolution behind
    // client_test.go's endpoint tests (Go resolves them inside NewClient).
    #[tokio::test]
    async fn test_resolve_region_chain() {
        let e = env(&[
            ("AWS_REGION", "eu-west-1"),
            ("AWS_DEFAULT_REGION", "us-west-2"),
        ]);
        let mut cfg = bedrock_config(no_opts());
        assert_eq!(resolve_region(&cfg, &e).await, "eu-west-1");

        cfg.provider_opts =
            serde_json::from_value(serde_json::json!({"region": "ap-south-1"})).unwrap();
        assert_eq!(resolve_region(&cfg, &e).await, "ap-south-1");

        let e2 = env(&[("AWS_DEFAULT_REGION", "us-west-2")]);
        assert_eq!(
            resolve_region(&bedrock_config(no_opts()), &e2).await,
            "us-west-2"
        );
        assert_eq!(
            resolve_region(&bedrock_config(no_opts()), &no_env()).await,
            "us-east-1"
        );
    }

    #[tokio::test]
    async fn test_resolve_endpoint() {
        let mut cfg = bedrock_config(no_opts());
        assert_eq!(
            resolve_endpoint(&cfg, "us-east-1"),
            "https://bedrock-runtime.us-east-1.amazonaws.com"
        );

        cfg.base_url = "https://bedrock-proxy.example.com".into();
        assert_eq!(
            resolve_endpoint(&cfg, "us-east-1"),
            "https://bedrock-proxy.example.com"
        );

        cfg.provider_opts =
            serde_json::from_value(serde_json::json!({"endpoint_url": "https://opt.example.com"}))
                .unwrap();
        assert_eq!(
            resolve_endpoint(&cfg, "us-east-1"),
            "https://opt.example.com"
        );
    }
}
