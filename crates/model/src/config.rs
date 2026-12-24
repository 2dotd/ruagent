//! Config types consumed by this crate: re-exported from `ruagent_config::latest`
//! (the schema crate), plus small accessors Go spells as map lookups.
//!
//! `environment` stays a local mirror until ru-config lands
//! `ruagent_platform::environment` (same async `Provider::get` signature).

use std::collections::BTreeMap;

use serde_json::Value;

pub use ruagent_config::latest::{
    context_size_from_provider_opts, parse_model_ref, AuthConfig, CapabilitiesConfig, CostConfig,
    ModelConfig, OutputCapabilitiesConfig, ProviderConfig, RoutingRule, StructuredOutput,
    TaskBudget, ThinkingBudget,
};

pub type ProviderOpts = BTreeMap<String, Value>;
pub type Providers = BTreeMap<String, ProviderConfig>;

/// Go `budget == nil || budget.IsDisabled()` call sites only test non-nil.
pub fn budget_is_disabled(b: Option<&ThinkingBudget>) -> bool {
    b.is_some_and(ThinkingBudget::is_disabled)
}

/// Go `latest.HasCustomBaseURL` with an optional providers map.
pub fn has_custom_base_url(m: &ModelConfig, providers: Option<&Providers>) -> bool {
    match providers {
        Some(p) => ruagent_config::latest::has_custom_base_url(m, p),
        None => !m.base_url.is_empty(),
    }
}

/// Accessors Go writes as `cfg.ProviderOpts["k"]` plus an async env expansion.
#[async_trait::async_trait]
pub trait ModelConfigExt {
    fn new(provider: impl Into<String> + Send, model: impl Into<String> + Send) -> Self;
    fn opt(&self, key: &str) -> Option<&Value>;
    fn opt_str(&self, key: &str) -> Option<&str>;
    fn opts_mut(&mut self) -> &mut ProviderOpts;
    /// Go `ModelConfig.ExpandEnv`: only `model` and `base_url` are expanded.
    async fn expand_env_with(&mut self, env: &dyn environment::Provider) -> Result<(), String>;
}

#[async_trait::async_trait]
impl ModelConfigExt for ModelConfig {
    fn new(provider: impl Into<String> + Send, model: impl Into<String> + Send) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            ..Default::default()
        }
    }
    fn opt(&self, key: &str) -> Option<&Value> {
        self.provider_opts.get(key)
    }
    fn opt_str(&self, key: &str) -> Option<&str> {
        self.opt(key)?.as_str()
    }
    fn opts_mut(&mut self) -> &mut ProviderOpts {
        &mut self.provider_opts
    }
    async fn expand_env_with(&mut self, env: &dyn environment::Provider) -> Result<(), String> {
        for field in [&mut self.model, &mut self.base_url] {
            if !field.is_empty() {
                *field = environment::expand(field, env).await?;
            }
        }
        Ok(())
    }
}

/// Mirror of `pkg/environment` with the signature ru-config announced.
pub mod environment {
    use std::collections::HashMap;

    use async_trait::async_trait;

    #[async_trait]
    pub trait Provider: Send + Sync {
        /// `Some(value)` when set (value may be empty), `None` when absent.
        async fn get(&self, name: &str) -> Option<String>;
    }

    #[derive(Debug, Default, Clone)]
    pub struct OsEnvProvider;

    #[async_trait]
    impl Provider for OsEnvProvider {
        async fn get(&self, name: &str) -> Option<String> {
            std::env::var(name).ok()
        }
    }

    #[derive(Debug, Default, Clone)]
    pub struct MapEnvProvider(pub HashMap<String, String>);

    impl MapEnvProvider {
        pub fn new<K: Into<String>, V: Into<String>>(
            pairs: impl IntoIterator<Item = (K, V)>,
        ) -> Self {
            Self(
                pairs
                    .into_iter()
                    .map(|(k, v)| (k.into(), v.into()))
                    .collect(),
            )
        }
    }

    #[async_trait]
    impl Provider for MapEnvProvider {
        async fn get(&self, name: &str) -> Option<String> {
            self.0.get(name).cloned()
        }
    }

    /// Port of `environment.Expand`: `${VAR}`, `$VAR`, and `${env.VAR}` (os.Expand semantics).
    pub async fn expand(value: &str, env: &dyn Provider) -> Result<String, String> {
        let value = value.replace("${env.", "${");
        let bytes = value.as_bytes();
        let mut out = String::with_capacity(value.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] != b'$' || i + 1 >= bytes.len() {
                let ch = value[i..].chars().next().expect("in bounds");
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
            let (name, consumed) = if bytes[i + 1] == b'{' {
                match value[i + 2..].find('}') {
                    Some(end) => (&value[i + 2..i + 2 + end], end + 3),
                    // os.Expand drops a lone "${" with no closing brace.
                    None => ("", bytes.len() - i),
                }
            } else {
                let rest = &value[i + 1..];
                let len = rest
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                    .count();
                if len == 0 {
                    out.push('$');
                    i += 1;
                    continue;
                }
                (&rest[..len], len + 1)
            };
            if !name.is_empty() {
                match env.get(name).await {
                    Some(v) => out.push_str(&v),
                    None => return Err(format!("environment variable {name:?} not set")),
                }
            }
            i += consumed;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::environment::{expand, MapEnvProvider};
    use super::*;
    use serde_json::json;

    #[test]
    fn thinking_budget_json_is_flat() {
        assert_eq!(
            serde_json::to_value(ThinkingBudget::effort("high")).unwrap(),
            json!("high")
        );
        assert_eq!(
            serde_json::to_value(ThinkingBudget::tokens(1024)).unwrap(),
            json!(1024)
        );
        let b: ThinkingBudget = serde_json::from_value(json!(-1)).unwrap();
        assert_eq!(b, ThinkingBudget::tokens(-1));
        assert!(serde_json::from_value::<ThinkingBudget>(json!("bogus")).is_err());
    }

    #[test]
    fn thinking_budget_is_disabled() {
        assert!(ThinkingBudget::tokens(0).is_disabled());
        assert!(ThinkingBudget::effort("NONE").is_disabled());
        assert!(!ThinkingBudget::tokens(-1).is_disabled());
        assert!(!ThinkingBudget::effort("adaptive").is_disabled());
        assert!(!budget_is_disabled(None));
    }

    #[test]
    fn thinking_budget_adaptive_effort() {
        assert_eq!(
            ThinkingBudget::effort("adaptive")
                .adaptive_effort()
                .as_deref(),
            Some("high")
        );
        assert_eq!(
            ThinkingBudget::effort(" Adaptive/Low ")
                .adaptive_effort()
                .as_deref(),
            Some("low")
        );
        assert_eq!(ThinkingBudget::effort("medium").adaptive_effort(), None);
    }

    #[test]
    fn model_config_json_tags() {
        let mut m = ModelConfig::new("openai", "gpt-4o");
        m.display_model = "hidden".into();
        m.max_tokens = Some(10);
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(
            v,
            json!({"provider":"openai","model":"gpt-4o","max_tokens":10})
        );
    }

    #[test]
    fn task_budget_wire_form() {
        assert_eq!(
            TaskBudget {
                r#type: String::new(),
                total: 5
            }
            .as_map()
            .map(Value::Object),
            Some(json!({"type":"tokens","total":5}))
        );
        assert_eq!(TaskBudget::default().as_map(), None);
    }

    #[test]
    fn parse_model_ref_splits_first_slash() {
        let m = parse_model_ref("dmr/ai/qwen3:latest").unwrap();
        assert_eq!(
            (m.provider.as_str(), m.model.as_str()),
            ("dmr", "ai/qwen3:latest")
        );
        assert!(parse_model_ref("noslash").is_err());
        assert!(parse_model_ref("/x").is_err());
    }

    #[test]
    fn context_size_shapes() {
        let mut o = ProviderOpts::new();
        for (v, want) in [
            (json!(4096), 4096),
            (json!(4096.0), 4096),
            (json!(" 2048 "), 2048),
            (json!(-5), 0),
            (json!("x"), 0),
            (json!(true), 0),
        ] {
            o.insert("context_size".into(), v);
            assert_eq!(context_size_from_provider_opts(&o), want);
        }
        assert_eq!(context_size_from_provider_opts(&ProviderOpts::new()), 0);
        let mut m = ModelConfig::new("dmr", "x");
        o.insert("context_size".into(), json!(8192));
        m.provider_opts = o;
        assert_eq!(m.effective_context_window(), 8192);
        m.context_window = Some(100);
        assert_eq!(m.effective_context_window(), 100);
        m.provider = "openai".into();
        m.context_window = None;
        assert_eq!(m.effective_context_window(), 0);
    }

    #[tokio::test]
    async fn expand_forms() {
        let env = MapEnvProvider::new([("A", "1"), ("B_2", "two")]);
        assert_eq!(
            expand("x${A}y$B_2/${env.A}", &env).await.unwrap(),
            "x1ytwo/1"
        );
        assert_eq!(expand("price $ 5", &env).await.unwrap(), "price $ 5");
        assert_eq!(expand("ünïcode ${A}", &env).await.unwrap(), "ünïcode 1");
        assert_eq!(
            expand("${MISSING}", &env).await.unwrap_err(),
            "environment variable \"MISSING\" not set"
        );
    }

    #[tokio::test]
    async fn expand_env_only_model_and_base_url() {
        let env = MapEnvProvider::new([("M", "gpt-x"), ("U", "http://h")]);
        let mut m = ModelConfig::new("${M}", "${M}");
        m.base_url = "${U}/v1".into();
        m.token_key = "${M}".into();
        m.expand_env_with(&env).await.unwrap();
        assert_eq!(
            (
                m.provider.as_str(),
                m.model.as_str(),
                m.base_url.as_str(),
                m.token_key.as_str()
            ),
            ("${M}", "gpt-x", "http://h/v1", "${M}")
        );
    }
}
