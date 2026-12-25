//! Port of docker-agent `pkg/environment`: environment/secret providers
//! (OS env, env files, /run/secrets, 1Password refs, credential helper,
//! Docker Desktop, ChatGPT login), `${VAR}` expansion and the
//! missing-variable error. Owned by ru-config.
//!
//! Go `Provider.Get(ctx, name) (string, bool)` maps to
//! `async fn get(&ctx, name) -> Option<String>`; `Some("")` is "found but empty".

mod chatgpt;
mod cmd_provider;
mod credential_helper;
mod default;
mod docker_desktop;
mod env;
mod env_files;
mod errors;
mod expand;
mod multi;
mod onepassword;
mod path_util;
mod prefixed;
mod sandbox;
mod secrets;
mod store;

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::Context;

pub use chatgpt::{
    get_explicit_credential, without_chatgpt_login, ChatGPTLoginProvider, ChatGPTTokenSource,
    CHATGPT_TOKEN_ENV_VAR,
};
pub use credential_helper::CredentialHelperProvider;
pub use default::{
    default_sources, default_sources_with, new_chain, new_default_provider, source_providers,
    Source,
};
pub use docker_desktop::{
    is_docker_domain_url, is_trusted_docker_url, DesktopInfo, DockerDesktopProvider,
    DOCKER_DESKTOP_EMAIL, DOCKER_DESKTOP_TOKEN_ENV, DOCKER_DESKTOP_USERNAME,
};
pub use env::{EnvFilesProvider, EnvListProvider, MapEnvProvider, NoEnvProvider, OsEnvProvider};
pub use env_files::{absolute_path, absolute_paths, read_env_file, read_env_files, KeyValuePair};
pub use errors::{secret_sources_help, RequiredEnvError, MODEL_SETUP_DOCS_URL, SECRETS_DOCS_URL};
pub use expand::{expand, expand_all, normalize_env_refs, os_expand, refs, to_values, ExpandError};
pub use multi::MultiProvider;
pub use onepassword::{OnePasswordNotAvailableError, OnePasswordProvider, Resolver};
pub use prefixed::{lookup_names, PrefixedProvider, ENV_OVERRIDE_PREFIX};
pub use sandbox::in_sandbox;
pub use secrets::RunSecretsProvider;
pub use store::{config_env_file_path, secret_stores, EnvFileStore, SecretStore};

/// Go `environment.Provider`.
#[async_trait]
pub trait Provider: Send + Sync {
    /// The variable's value (possibly empty) when found, `None` otherwise.
    async fn get(&self, ctx: &Context, name: &str) -> Option<String>;
}

#[async_trait]
impl<P: Provider + ?Sized> Provider for Arc<P> {
    async fn get(&self, ctx: &Context, name: &str) -> Option<String> {
        (**self).get(ctx, name).await
    }
}

#[async_trait]
impl<P: Provider + ?Sized> Provider for Box<P> {
    async fn get(&self, ctx: &Context, name: &str) -> Option<String> {
        (**self).get(ctx, name).await
    }
}

/// Shared, type-erased provider handle.
pub type DynProvider = Arc<dyn Provider>;

#[cfg(test)]
pub(crate) mod testutil {
    use tokio::sync::MutexGuard;

    /// Serializes tests that mutate process-global state (env vars, the
    /// support::paths config-dir override). Delegates to the crate-wide
    /// lock so environment and userconfig tests cannot interleave.
    pub async fn global_lock() -> MutexGuard<'static, ()> {
        crate::test_lock::lock().await
    }

    pub fn global_lock_blocking() -> MutexGuard<'static, ()> {
        crate::test_lock::lock_blocking()
    }

    pub fn set_env(k: &str, v: &str) {
        std::env::set_var(k, v);
    }

    pub fn unset_env(k: &str) {
        std::env::remove_var(k);
    }

    /// Points the support::paths config dir at a temp dir for the guard's lifetime.
    pub struct TempConfigDir {
        pub dir: tempfile::TempDir,
    }

    impl TempConfigDir {
        pub fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            ruagent_support::paths::set_config_dir(dir.path());
            TempConfigDir { dir }
        }
    }

    impl Drop for TempConfigDir {
        fn drop(&mut self) {
            ruagent_support::paths::set_config_dir("");
        }
    }
}
