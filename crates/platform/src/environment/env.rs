//! Port of `pkg/environment/env.go`.

use std::collections::HashMap;
use std::path::PathBuf;

use async_trait::async_trait;
use ruagent_core::Context;

use super::env_files::{read_env_files, KeyValuePair};
use super::Provider;

/// The process environment.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsEnvProvider;

impl OsEnvProvider {
    pub fn new() -> Self {
        OsEnvProvider
    }
}

#[async_trait]
impl Provider for OsEnvProvider {
    async fn get(&self, _: &Context, name: &str) -> Option<String> {
        std::env::var_os(name).map(|v| v.to_string_lossy().into_owned())
    }
}

/// A `KEY=VALUE` list (first match wins).
#[derive(Debug, Default, Clone)]
pub struct EnvListProvider {
    env: Vec<String>,
}

impl EnvListProvider {
    pub fn new<I: IntoIterator<Item = S>, S: Into<String>>(env: I) -> Self {
        EnvListProvider {
            env: env.into_iter().map(Into::into).collect(),
        }
    }
}

#[async_trait]
impl Provider for EnvListProvider {
    async fn get(&self, _: &Context, name: &str) -> Option<String> {
        self.env.iter().find_map(|e| match e.split_once('=') {
            Some((n, v)) if n == name => Some(v.to_string()),
            _ => None,
        })
    }
}

/// A static map of variables.
#[derive(Debug, Default, Clone)]
pub struct MapEnvProvider {
    vars: HashMap<String, String>,
}

impl MapEnvProvider {
    pub fn new<I: IntoIterator<Item = (K, V)>, K: Into<String>, V: Into<String>>(vars: I) -> Self {
        MapEnvProvider {
            vars: vars
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        }
    }
}

#[async_trait]
impl Provider for MapEnvProvider {
    async fn get(&self, _: &Context, name: &str) -> Option<String> {
        self.vars.get(name).cloned()
    }
}

/// Never finds anything.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoEnvProvider;

impl NoEnvProvider {
    pub fn new() -> Self {
        NoEnvProvider
    }
}

#[async_trait]
impl Provider for NoEnvProvider {
    async fn get(&self, _: &Context, _: &str) -> Option<String> {
        None
    }
}

/// Values read once from env files (first occurrence wins on lookup).
#[derive(Debug, Default, Clone)]
pub struct EnvFilesProvider {
    values: Vec<KeyValuePair>,
}

impl EnvFilesProvider {
    pub fn new(abs_env_files: &[PathBuf]) -> std::io::Result<Self> {
        Ok(EnvFilesProvider {
            values: read_env_files(abs_env_files)?,
        })
    }
}

#[async_trait]
impl Provider for EnvFilesProvider {
    async fn get(&self, _: &Context, name: &str) -> Option<String> {
        self.values
            .iter()
            .find(|kv| kv.key == name)
            .map(|kv| kv.value.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil;
    use super::*;

    #[tokio::test]
    async fn os_env_provider() {
        let _g = testutil::global_lock().await;
        testutil::set_env("RUAGENT_ENV_TEST1", "VALUE1");
        testutil::set_env("RUAGENT_ENV_TEST2", "VALUE2");
        let ctx = Context::background();
        let p = OsEnvProvider::new();
        assert_eq!(
            p.get(&ctx, "RUAGENT_ENV_TEST1").await.as_deref(),
            Some("VALUE1")
        );
        assert_eq!(
            p.get(&ctx, "RUAGENT_ENV_TEST2").await.as_deref(),
            Some("VALUE2")
        );
        assert_eq!(p.get(&ctx, "RUAGENT_ENV_NOT_FOUND").await, None);
        testutil::unset_env("RUAGENT_ENV_TEST1");
        testutil::unset_env("RUAGENT_ENV_TEST2");
    }

    #[tokio::test]
    async fn env_list_provider() {
        let ctx = Context::background();
        let p = EnvListProvider::new(["TEST1=VALUE1", "TEST2=VALUE2"]);
        assert_eq!(p.get(&ctx, "TEST1").await.as_deref(), Some("VALUE1"));
        assert_eq!(p.get(&ctx, "TEST2").await.as_deref(), Some("VALUE2"));
        assert_eq!(p.get(&ctx, "NOT_FOUND").await, None);
    }

    #[tokio::test]
    async fn env_list_value_with_equals_and_empty() {
        let ctx = Context::background();
        let p = EnvListProvider::new(["A=b=c", "E=", "NOEQ"]);
        assert_eq!(p.get(&ctx, "A").await.as_deref(), Some("b=c"));
        assert_eq!(p.get(&ctx, "E").await.as_deref(), Some(""));
        assert_eq!(p.get(&ctx, "NOEQ").await, None);
    }

    #[tokio::test]
    async fn no_env_provider() {
        assert_eq!(
            NoEnvProvider::new()
                .get(&Context::background(), "PATH")
                .await,
            None
        );
    }
}
