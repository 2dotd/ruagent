//! Port of `pkg/config/latest/auth.go` (behaviour; structs are in types.rs).

use std::collections::{BTreeMap, BTreeSet};

use super::types::{
    AuthConfig, FederationAuthConfig, IdentityTokenSourceConfig, ModelConfig, ProviderConfig,
};

pub const AUTH_TYPE_WORKLOAD_IDENTITY_FEDERATION: &str = "workload_identity_federation";

/// The auth that applies to `m`: model-level wins over the provider's.
pub fn effective_auth<'a>(
    m: &'a ModelConfig,
    providers: &'a BTreeMap<String, ProviderConfig>,
) -> Option<&'a AuthConfig> {
    if m.auth.is_some() {
        return m.auth.as_ref();
    }
    providers.get(&m.provider).and_then(|p| p.auth.as_ref())
}

/// The underlying provider type, resolving custom provider names.
pub fn effective_provider_type(
    m: &ModelConfig,
    providers: &BTreeMap<String, ProviderConfig>,
) -> String {
    match providers.get(&m.provider) {
        Some(p) if !p.provider.is_empty() => p.provider.clone(),
        _ => m.provider.clone(),
    }
}

impl AuthConfig {
    /// Env vars the identity-token source reads (sorted, de-duplicated).
    pub fn env_vars(this: Option<&Self>) -> Vec<String> {
        let Some(a) = this else { return Vec::new() };
        if a.r#type != AUTH_TYPE_WORKLOAD_IDENTITY_FEDERATION {
            return Vec::new();
        }
        let Some(src) = a
            .federation
            .as_ref()
            .and_then(|f| f.identity_token.as_ref())
        else {
            return Vec::new();
        };
        let mut seen = BTreeSet::new();
        if !src.env.is_empty() {
            seen.insert(src.env.clone());
        }
        let mut collect = |s: &str| {
            for name in crate::types::os_expand_names(s) {
                if !name.is_empty() {
                    seen.insert(name);
                }
            }
        };
        if !src.url.is_empty() {
            collect(&src.url);
        }
        for v in src.headers.values() {
            collect(v);
        }
        seen.into_iter().collect()
    }

    /// Go `(*AuthConfig).Validate` (nil receivers are valid).
    pub fn validate(this: Option<&Self>, provider_type: &str) -> Result<(), String> {
        let Some(a) = this else { return Ok(()) };
        match a.r#type.as_str() {
            "" => Err("auth.type is required".into()),
            AUTH_TYPE_WORKLOAD_IDENTITY_FEDERATION => {
                if !provider_type.is_empty() && provider_type != "anthropic" {
                    return Err(format!(
                        "auth.type {:?} is only supported with the anthropic provider (got {provider_type:?})",
                        a.r#type
                    ));
                }
                FederationAuthConfig::validate(a.federation.as_ref())
                    .map_err(|e| format!("auth: {e}"))
            }
            other => Err(format!("unsupported auth.type {other:?}")),
        }
    }
}

impl FederationAuthConfig {
    fn validate(this: Option<&Self>) -> Result<(), String> {
        let Some(f) = this else {
            return Err("workload_identity_federation block is required when auth.type is workload_identity_federation".into());
        };
        if f.federation_rule_id.is_empty() {
            return Err("federation_rule_id is required".into());
        }
        if !f.federation_rule_id.starts_with("fdrl_") {
            return Err(format!(
                "federation_rule_id must start with \"fdrl_\" (got {:?})",
                f.federation_rule_id
            ));
        }
        if f.organization_id.is_empty() {
            return Err("organization_id is required".into());
        }
        if !f.service_account_id.is_empty() && !f.service_account_id.starts_with("svac_") {
            return Err(format!(
                "service_account_id must start with \"svac_\" when set (got {:?})",
                f.service_account_id
            ));
        }
        match &f.identity_token {
            None => Err("identity_token is required".into()),
            Some(t) => t.validate(),
        }
    }
}

impl IdentityTokenSourceConfig {
    fn set_sources(&self) -> Vec<&'static str> {
        let mut names = Vec::new();
        if !self.file.is_empty() {
            names.push("file");
        }
        if !self.env.is_empty() {
            names.push("env");
        }
        if !self.command.is_empty() {
            names.push("command");
        }
        if !self.url.is_empty() {
            names.push("url");
        }
        names
    }

    fn validate(&self) -> Result<(), String> {
        let sources = self.set_sources();
        match sources.len() {
            0 => {
                return Err(
                    "identity_token requires exactly one of: file, env, command, url".into(),
                )
            }
            1 => {}
            _ => {
                return Err(format!(
                    "identity_token must set exactly one of file, env, command, url (got {})",
                    sources.join(", ")
                ))
            }
        }
        if self.url.is_empty() {
            if !self.headers.is_empty() {
                return Err(
                    "identity_token.headers can only be used with identity_token.url".into(),
                );
            }
            if !self.response_field.is_empty() {
                return Err(
                    "identity_token.response_field can only be used with identity_token.url".into(),
                );
            }
        }
        if let Some(i) = self.command.iter().position(String::is_empty) {
            return Err(format!("identity_token.command[{i}] must not be empty"));
        }
        Ok(())
    }
}
