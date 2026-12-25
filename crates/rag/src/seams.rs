//! Local seams for packages not yet ported elsewhere. Each is swapped for the
//! real implementation once it lands (tracked in docs/port/rag.md):
//!
//! - [`RuntimeConfig`]: subset of Go `config.RuntimeConfig` (configload).
//! - [`ProviderSource`]: Go `*provider.Registry` as RAG uses it.
//! - [`ModelStore`] + [`Cost`]: the pricing part of `modelsdev.Store`.
//! - [`expand`]: engine-less `pkg/js` Expander (`expand_off.go`).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use regex::Regex;
use ruagent_core::provider::{ModelId, Provider};
use ruagent_core::Context;
use ruagent_model::config::environment;
use ruagent_model::config::{ModelConfig, ProviderConfig};
use ruagent_model::provider::factory::{unknown_provider_error, Registry};
use ruagent_model::provider::options;

use crate::errors::Result;

pub type Models = BTreeMap<String, ModelConfig>;
pub type Providers = BTreeMap<String, ProviderConfig>;

/// Builds model providers (Go `RuntimeConfig.ProviderRegistryOrDefault().New`).
#[async_trait]
pub trait ProviderSource: Send + Sync {
    async fn new_provider(
        &self,
        ctx: &Context,
        cfg: &ModelConfig,
        env: Arc<dyn environment::Provider>,
        gateway: &str,
        providers: &Providers,
    ) -> Result<Arc<dyn Provider>>;
}

/// [`ProviderSource`] over the model crate's factory registry.
pub struct RegistrySource(pub Arc<Registry>);

#[async_trait]
impl ProviderSource for RegistrySource {
    async fn new_provider(
        &self,
        ctx: &Context,
        cfg: &ModelConfig,
        env: Arc<dyn environment::Provider>,
        gateway: &str,
        providers: &Providers,
    ) -> Result<Arc<dyn Provider>> {
        let opts = vec![
            options::with_gateway(gateway),
            options::with_providers(providers.clone()),
        ];
        let p = self.0.new_provider(ctx, cfg, env, opts).await?;
        Ok(p)
    }
}

/// Fallback when no registry is configured (Go `provider.EmptyRegistry`).
struct EmptySource;

#[async_trait]
impl ProviderSource for EmptySource {
    async fn new_provider(
        &self,
        _: &Context,
        cfg: &ModelConfig,
        _: Arc<dyn environment::Provider>,
        _: &str,
        _: &Providers,
    ) -> Result<Arc<dyn Provider>> {
        Err(unknown_provider_error(&cfg.provider).into())
    }
}

/// Go `modelsdev.Rates`: USD per 1M tokens.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

/// Go `modelsdev.CostTier`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CostTier {
    pub rates: Rates,
    pub tier_type: String,
    pub size: i64,
}

/// Go `modelsdev.Cost`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cost {
    pub base: Rates,
    pub tiers: Vec<CostTier>,
}

impl Cost {
    /// Go `RatesFor`: highest context tier exceeded by the prompt, else base.
    pub fn rates_for(&self, prompt_tokens: i64) -> Rates {
        let mut best: Option<&CostTier> = None;
        for t in &self.tiers {
            if !t.tier_type.is_empty() && t.tier_type != "context" {
                continue;
            }
            if prompt_tokens > t.size && best.map_or(true, |b| t.size > b.size) {
                best = Some(t);
            }
        }
        best.map_or(self.base, |b| b.rates)
    }
}

/// Pricing lookups (Go `modelStore` interface over `modelsdev.Store`).
#[async_trait]
pub trait ModelStore: Send + Sync {
    /// `Ok(None)` when the model exists but has no pricing.
    async fn get_cost(&self, ctx: &Context, id: &ModelId) -> Result<Option<Cost>>;
}

/// In-memory [`ModelStore`] (Go `modelsdev.NewDatabaseStore`).
#[derive(Default)]
pub struct MemoryModelStore {
    pub models: HashMap<ModelId, Option<Cost>>,
}

#[async_trait]
impl ModelStore for MemoryModelStore {
    async fn get_cost(&self, _: &Context, id: &ModelId) -> Result<Option<Cost>> {
        self.models
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("model {id} not found"))
    }
}

/// Bridges the platform env provider (context-aware) to the model crate's
/// mirror trait used by the provider registry.
struct PlatformEnv(ruagent_platform::environment::DynProvider);

#[async_trait]
impl environment::Provider for PlatformEnv {
    async fn get(&self, name: &str) -> Option<String> {
        self.0.get(&Context::background(), name).await
    }
}

/// Subset of Go `config.RuntimeConfig` used by RAG.
#[derive(Clone, Default)]
pub struct RuntimeConfig {
    pub working_dir: String,
    pub models_gateway: String,
    pub models: Models,
    pub providers: Providers,
    pub env_provider: Option<Arc<dyn environment::Provider>>,
    pub provider_registry: Option<Arc<dyn ProviderSource>>,
    pub models_dev_store: Option<Arc<dyn ModelStore>>,
}

impl RuntimeConfig {
    /// Builds the RAG view of the configload `RuntimeConfig` (what the team
    /// loader holds). Pricing stays unset until `modelsdev::Store` has costs.
    pub fn from_configload(rc: &ruagent_configload::config::RuntimeConfig) -> Self {
        Self {
            working_dir: rc.working_dir.clone(),
            models_gateway: rc.models_gateway.clone(),
            models: rc.models.clone().unwrap_or_default(),
            providers: rc.providers.clone().unwrap_or_default(),
            env_provider: Some(Arc::new(PlatformEnv(rc.env_provider()))),
            provider_registry: Some(Arc::new(RegistrySource(rc.provider_registry_or_default()))),
            models_dev_store: None,
        }
    }

    pub fn env_provider(&self) -> Arc<dyn environment::Provider> {
        self.env_provider
            .clone()
            .unwrap_or_else(|| Arc::new(environment::OsEnvProvider))
    }

    pub fn provider_registry_or_default(&self) -> Arc<dyn ProviderSource> {
        self.provider_registry
            .clone()
            .unwrap_or_else(|| Arc::new(EmptySource))
    }
}

/// Go `findClosingBrace`: index of the `}` closing a `${` that starts
/// right before `pos`; handles nesting and quoted strings.
pub(crate) fn find_closing_brace(text: &[u8], pos: usize) -> Option<usize> {
    let mut depth = 1;
    let mut quote = 0u8;
    let mut i = pos;
    while i < text.len() && depth > 0 {
        let ch = text[i];
        if quote != 0 {
            if ch == b'\\' && i + 1 < text.len() {
                i += 2;
                continue;
            }
            if ch == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }
        match ch {
            b'"' | b'\'' | b'`' => quote = ch,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

static REFERENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(env\.)?([A-Za-z_][A-Za-z0-9_]*)\s*$").expect("valid regex"));

/// Go `Expander.Expand` without the JS engine: `${name}` from `values`,
/// `${env.NAME}` from `env` (unset → empty); other expressions stay as-is.
pub async fn expand(
    text: &str,
    values: &HashMap<&str, String>,
    env: Option<&dyn environment::Provider>,
) -> String {
    if !text.contains("${") {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let Some(idx) = text[i..].find("${") else {
            out.push_str(&text[i..]);
            break;
        };
        let start = i + idx;
        out.push_str(&text[i..start]);
        let Some(end) = find_closing_brace(bytes, start + 2) else {
            out.push_str(&text[start..]);
            break;
        };
        let expr = &text[start + 2..end];
        let resolved = match REFERENCE.captures(expr) {
            None => None,
            Some(m) if m.get(1).is_none() => values.get(&m[2]).cloned(),
            Some(m) => match env {
                None => None,
                Some(env) => Some(env.get(&m[2]).await.unwrap_or_default()),
            },
        };
        match resolved {
            Some(v) => out.push_str(&v),
            None => out.push_str(&text[start..=end]),
        }
        i = end + 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn expand_values_env_and_unknown() {
        let env = environment::MapEnvProvider::new([("HOME", "/h")]);
        let values = HashMap::from([("path", "a.go".to_string())]);
        let got = expand(
            "p=${path} h=${env.HOME} u=${env.NOPE} x=${missing} j=${1 + 2} open=${",
            &values,
            Some(&env),
        )
        .await;
        assert_eq!(got, "p=a.go h=/h u= x=${missing} j=${1 + 2} open=${");
        assert_eq!(expand("plain", &values, None).await, "plain");
        assert_eq!(expand("${ \"}\" }", &values, None).await, "${ \"}\" }");
    }

    #[test]
    fn from_configload_maps_fields() {
        let mut rc = ruagent_configload::config::RuntimeConfig::default();
        rc.working_dir = "/w".into();
        rc.models_gateway = "gw".into();
        rc.models = Some(Models::from([("m".to_string(), ModelConfig::default())]));
        let r = RuntimeConfig::from_configload(&rc);
        assert_eq!((r.working_dir.as_str(), r.models_gateway.as_str()), ("/w", "gw"));
        assert!(r.models.contains_key("m") && r.providers.is_empty());
        assert!(r.env_provider.is_some() && r.provider_registry.is_some());
    }

    #[test]
    fn rates_for_selects_highest_exceeded_tier() {
        let c = Cost {
            base: Rates {
                input: 1.0,
                ..Default::default()
            },
            tiers: vec![
                CostTier {
                    rates: Rates {
                        input: 3.0,
                        ..Default::default()
                    },
                    tier_type: "context".into(),
                    size: 200_000,
                },
                CostTier {
                    rates: Rates {
                        input: 9.0,
                        ..Default::default()
                    },
                    tier_type: "other".into(),
                    size: 1,
                },
            ],
        };
        assert_eq!(c.rates_for(200_000).input, 1.0);
        assert_eq!(c.rates_for(200_001).input, 3.0);
    }
}
