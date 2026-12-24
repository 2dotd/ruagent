//! Port of `pkg/model/provider/catalog`: embedded built-in provider metadata.

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::modelsdev::canonical_provider_id;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApiFlavor {
    #[serde(rename = "openai")]
    OpenAI,
    #[serde(rename = "openai-compatible")]
    OpenAICompatible,
    #[serde(rename = "gateway")]
    Gateway,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    pub name: String,
    pub api_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_flavor: Option<ApiFlavor>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub token_env_vars: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_model: String,
    #[serde(default)]
    pub requires_configuration: bool,
    #[serde(default)]
    pub merge_consecutive_messages: bool,
    #[serde(default)]
    pub auto_responses: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsupported_input_modalities: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_catalog_models: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub query_params: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hint: String,
}

const PROVIDERS_JSON: &str = include_str!("providers.json");

fn ordered_providers() -> &'static [Provider] {
    static P: OnceLock<Vec<Provider>> = OnceLock::new();
    P.get_or_init(|| serde_json::from_str(PROVIDERS_JSON).expect("decode embedded providers"))
}

pub fn providers() -> &'static HashMap<String, Provider> {
    static M: OnceLock<HashMap<String, Provider>> = OnceLock::new();
    M.get_or_init(|| {
        ordered_providers()
            .iter()
            .map(|p| (p.name.clone(), p.clone()))
            .collect()
    })
}

/// JSON order, which is selection priority.
pub fn ordered() -> &'static [Provider] {
    ordered_providers()
}

pub fn default_models() -> HashMap<String, String> {
    providers()
        .iter()
        .filter(|(_, p)| !p.default_model.is_empty())
        .map(|(n, p)| (n.clone(), p.default_model.clone()))
        .collect()
}

pub fn credential_providers() -> Vec<Provider> {
    ordered()
        .iter()
        .filter(|p| {
            !p.default_model.is_empty() && !p.requires_configuration && !p.token_env_vars.is_empty()
        })
        .map(|p| {
            let mut p = p.clone();
            if p.hint.is_empty() {
                p.hint = p.token_env_vars[0].clone();
                if p.token_env_vars.len() > 1 {
                    p.hint += &format!(" (or {})", p.token_env_vars[1..].join(", "));
                }
            }
            p
        })
        .collect()
}

pub fn find(name: &str) -> Option<&'static Provider> {
    providers().get(canonical_provider_id(name))
}

/// Unknown names return zero metadata.
pub fn lookup(name: &str) -> Provider {
    find(name).cloned().unwrap_or_default()
}

pub fn is_default_endpoint(name: &str, endpoint: &str) -> bool {
    endpoint.is_empty()
        || endpoint.trim_end_matches('/') == lookup(name).base_url.trim_end_matches('/')
}

pub fn is_chatgpt_login_endpoint(endpoint: &str) -> bool {
    is_default_endpoint("chatgpt", endpoint) || is_default_endpoint("openai", endpoint)
}

/// Alternatives apply only to the built-in token key, never to an override.
pub fn token_keys(name: &str, token_key: &str) -> Vec<String> {
    let p = lookup(name);
    if !token_key.is_empty() && p.token_env_vars.first().is_some_and(|k| k == token_key) {
        return p.token_env_vars;
    }
    vec![token_key.to_string()]
}

pub fn all_providers() -> Vec<String> {
    let mut v: Vec<_> = providers().keys().cloned().collect();
    v.sort();
    v
}

pub fn is_known_provider(name: &str) -> bool {
    find(&name.to_lowercase()).is_some()
}

pub fn is_catalog_provider(name: &str) -> bool {
    find(name).is_some_and(|p| !p.requires_configuration)
}

pub fn is_catalog_model_excluded(provider: &str, model: &str) -> bool {
    lookup(provider)
        .excluded_catalog_models
        .iter()
        .any(|m| m == model)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canonical_header_key(h: &str) -> String {
        h.split('-')
            .map(|w| {
                let mut c = w.chars();
                c.next()
                    .map(|f| f.to_ascii_uppercase().to_string() + &c.as_str().to_ascii_lowercase())
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join("-")
    }

    #[test]
    fn embedded_providers() {
        let ps = ordered();
        assert!(!ps.is_empty());
        assert_eq!(providers().len(), ps.len());
        for (name, alias) in providers() {
            assert_eq!(name.to_lowercase(), *name);
            assert_eq!(&lookup(name), alias);
            for (h, v) in &alias.headers {
                assert_eq!(&canonical_header_key(h), h, "{name}");
                assert!(!v.contains('\r') && !v.contains('\n'));
            }
            let mut dedup = alias.token_env_vars.clone();
            dedup.dedup();
            assert_eq!(dedup.len(), alias.token_env_vars.len());
            assert!(alias.token_env_vars.iter().all(|k| !k.is_empty()));
            assert!(alias
                .query_params
                .iter()
                .all(|(k, v)| !k.is_empty() && !v.is_empty()));
            for m in &alias.unsupported_input_modalities {
                assert!(
                    ["image", "pdf", "audio", "video"].contains(&m.as_str()),
                    "{m}"
                );
            }
            assert!(alias.excluded_catalog_models.iter().all(|m| !m.is_empty()));
        }
    }

    #[test]
    fn provider_api_flavor() {
        for (p, want) in [
            ("openai", ApiFlavor::OpenAI),
            ("chatgpt", ApiFlavor::OpenAI),
            ("azure", ApiFlavor::OpenAI),
            ("mistral", ApiFlavor::OpenAICompatible),
            ("openrouter", ApiFlavor::Gateway),
        ] {
            assert_eq!(find(p).unwrap().api_flavor, Some(want), "{p}");
        }
    }

    #[test]
    fn credential_providers_follow_json_order() {
        let cps = credential_providers();
        assert!(!cps.is_empty());
        let mut last = -1i64;
        for p in &cps {
            let idx = ordered().iter().position(|e| e.name == p.name).unwrap() as i64;
            assert!(idx > last, "selection must follow JSON order");
            last = idx;
            assert!(!providers()[&p.name].api_type.is_empty());
            assert!(!default_models()[&p.name].is_empty());
            assert!(!p.token_env_vars.is_empty());
            assert!(!p.hint.is_empty());
        }
        let gh = cps.iter().find(|p| p.name == "github-copilot").unwrap();
        assert_eq!(gh.hint, "GITHUB_TOKEN (or GH_TOKEN)");
    }

    #[test]
    fn token_keys_cases() {
        for (name, alias) in providers() {
            if let Some(first) = alias.token_env_vars.first() {
                assert_eq!(token_keys(name, first), alias.token_env_vars);
            }
            assert_eq!(token_keys(name, "CUSTOM_TOKEN"), vec!["CUSTOM_TOKEN"]);
            assert_eq!(token_keys(name, ""), vec![""]);
        }
        assert_eq!(lookup("unknown"), Provider::default());
        assert_eq!(token_keys("unknown", "CUSTOM_TOKEN"), vec!["CUSTOM_TOKEN"]);
    }

    #[test]
    fn is_catalog_provider_matches_requires_configuration() {
        for (name, p) in providers() {
            assert_eq!(
                !p.requires_configuration,
                is_catalog_provider(name),
                "{name}"
            );
        }
        assert!(!is_catalog_provider("nope"));
    }

    #[test]
    fn legacy_names_resolve() {
        assert_eq!(find("fireworks").unwrap().name, "fireworks-ai");
        assert!(is_known_provider("OpenAI"));
        assert!(!is_known_provider("nope"));
    }

    #[test]
    fn default_endpoint_trailing_slash() {
        assert!(is_default_endpoint("openai", ""));
        assert!(is_default_endpoint("openai", "https://api.openai.com/v1/"));
        assert!(!is_default_endpoint("openai", "http://localhost:8000/v1"));
        assert!(is_chatgpt_login_endpoint(
            "https://chatgpt.com/backend-api/codex"
        ));
    }

    #[test]
    fn all_providers_sorted() {
        let all = all_providers();
        let mut sorted = all.clone();
        sorted.sort();
        assert_eq!(all, sorted);
        assert!(all.contains(&"dmr".to_string()));
    }
}
