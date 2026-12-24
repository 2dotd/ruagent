//! Port of `pkg/environment/default.go`: the default source chain.

use std::sync::Arc;

use super::{
    config_env_file_path, ChatGPTLoginProvider, CredentialHelperProvider, DockerDesktopProvider,
    DynProvider, EnvFilesProvider, OnePasswordProvider, OsEnvProvider, PrefixedProvider,
    RunSecretsProvider,
};

/// A named provider in the default chain.
#[derive(Clone)]
pub struct Source {
    pub name: String,
    pub provider: DynProvider,
}

impl Source {
    fn new(name: &str, provider: DynProvider) -> Self {
        Source {
            name: name.into(),
            provider,
        }
    }
}

/// Go `DefaultSources`, without a credential helper (see [`default_sources_with`]).
pub fn default_sources() -> Vec<Source> {
    default_sources_with(None)
}

/// Go `DefaultSources`. Go reads `credential_helper` from userconfig itself;
/// here the caller passes it (`(command, args)`) so this module stays free of
/// the userconfig dependency.
pub fn default_sources_with(credential_helper: Option<(String, Vec<String>)>) -> Vec<Source> {
    let mut sources = vec![
        Source::new("environment", Arc::new(OsEnvProvider)),
        Source::new("run-secrets", Arc::new(RunSecretsProvider::new())),
    ];
    let path = config_env_file_path();
    match std::fs::metadata(&path) {
        Ok(_) => match EnvFilesProvider::new(std::slice::from_ref(&path)) {
            Ok(p) => sources.push(Source::new("config-env-file", Arc::new(p))),
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "Ignoring unreadable docker agent env file")
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "Ignoring unreadable docker agent env file")
        }
    }
    sources.push(Source::new(
        "chatgpt-login",
        Arc::new(ChatGPTLoginProvider::new()),
    ));
    if let Some((cmd, args)) = credential_helper.filter(|(c, _)| !c.is_empty()) {
        sources.push(Source::new(
            "credential-helper",
            Arc::new(CredentialHelperProvider::new(cmd, args)),
        ));
    }
    sources.push(Source::new(
        "docker-desktop",
        Arc::new(DockerDesktopProvider::new()),
    ));
    sources
}

/// Go `NewDefaultProvider`.
pub fn new_default_provider() -> OnePasswordProvider {
    new_chain(source_providers(default_sources()))
}

/// Go `NewChain`: prefixed overrides first, then `op://` resolution.
pub fn new_chain(providers: Vec<DynProvider>) -> OnePasswordProvider {
    OnePasswordProvider::new(Arc::new(PrefixedProvider::new(providers)))
}

/// Go `SourceProviders`.
pub fn source_providers(sources: Vec<Source>) -> Vec<DynProvider> {
    sources.into_iter().map(|s| s.provider).collect()
}

#[cfg(test)]
mod tests {
    use ruagent_core::Context;

    use super::super::testutil::{
        global_lock, global_lock_blocking, set_env, unset_env, TempConfigDir,
    };
    use super::super::Provider;
    use super::*;

    fn names() -> Vec<String> {
        default_sources().into_iter().map(|s| s.name).collect()
    }

    fn idx(names: &[String], n: &str) -> Option<usize> {
        names.iter().position(|x| x == n)
    }

    #[test]
    fn default_sources_order() {
        let _g = global_lock_blocking();
        let names = names();
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len());
        let env = idx(&names, "environment").unwrap();
        let secrets = idx(&names, "run-secrets").unwrap();
        let desktop = idx(&names, "docker-desktop").unwrap();
        assert!(secrets > env && desktop > secrets);
    }

    #[test]
    fn credential_helper_is_added_before_desktop() {
        let _g = global_lock_blocking();
        let names: Vec<String> = default_sources_with(Some(("helper".into(), vec![])))
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(idx(&names, "credential-helper").unwrap() < idx(&names, "docker-desktop").unwrap());
        let names: Vec<String> = default_sources_with(Some((String::new(), vec![])))
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(idx(&names, "credential-helper").is_none());
    }

    #[tokio::test]
    async fn default_provider_uses_default_sources() {
        let _g = global_lock().await;
        set_env("SOME_DOCKER_AGENT_TEST_ONLY_VAR", "value");
        let got = new_default_provider()
            .get(&Context::background(), "SOME_DOCKER_AGENT_TEST_ONLY_VAR")
            .await;
        unset_env("SOME_DOCKER_AGENT_TEST_ONLY_VAR");
        assert_eq!(got.as_deref(), Some("value"));
    }

    #[tokio::test]
    async fn prefixed_name_wins_across_sources() {
        let _g = global_lock().await;
        let t = TempConfigDir::new();
        std::fs::write(
            t.dir.path().join(".env"),
            "DOCKER_AGENT_ENV_RUAGENT_MY_TEST_KEY=from-config-env\n",
        )
        .unwrap();
        set_env("RUAGENT_MY_TEST_KEY", "from-shell");
        let got = new_default_provider()
            .get(&Context::background(), "RUAGENT_MY_TEST_KEY")
            .await;
        unset_env("RUAGENT_MY_TEST_KEY");
        assert_eq!(got.as_deref(), Some("from-config-env"));
    }

    #[test]
    fn without_config_env_file() {
        let _g = global_lock_blocking();
        let _t = TempConfigDir::new();
        assert!(idx(&names(), "config-env-file").is_none());
    }

    #[tokio::test]
    async fn reads_config_env_file() {
        let _g = global_lock().await;
        let t = TempConfigDir::new();
        std::fs::write(t.dir.path().join(".env"), "MY_TEST_KEY=from-config-env\n").unwrap();
        let sources = default_sources();
        let names: Vec<String> = sources.iter().map(|s| s.name.clone()).collect();
        let ci = idx(&names, "config-env-file").unwrap();
        assert!(ci > idx(&names, "run-secrets").unwrap());
        assert!(ci < idx(&names, "docker-desktop").unwrap());
        let got = sources[ci]
            .provider
            .get(&Context::background(), "MY_TEST_KEY")
            .await;
        assert_eq!(got.as_deref(), Some("from-config-env"));
    }

    #[test]
    fn skips_malformed_config_env_file() {
        let _g = global_lock_blocking();
        let t = TempConfigDir::new();
        std::fs::write(t.dir.path().join(".env"), "not a key value line\n").unwrap();
        assert!(idx(&names(), "config-env-file").is_none());
    }
}
