//! Port of `pkg/environment/chatgpt.go` (context flags + login provider).
//!
//! The default token source reads the stored ChatGPT login from
//! `crate::chatgpt` (Go `chatgpt.AccessToken`); tests inject their own
//! [`ChatGPTTokenSource`] via [`ChatGPTLoginProvider::with_source`].

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::Context;

use super::Provider;

/// Go `chatgpt.TokenEnvVar`.
pub const CHATGPT_TOKEN_ENV_VAR: &str = "CHATGPT_OAUTH_TOKEN";

#[derive(Debug, Clone, Copy)]
struct CredentialPresenceKey;

#[derive(Debug, Clone, Copy)]
struct SkipChatGPTLoginKey;

/// Go `WithoutChatGPTLogin`.
pub fn without_chatgpt_login(ctx: &Context) -> Context {
    ctx.with_value(SkipChatGPTLoginKey)
}

pub(crate) fn credential_presence_only(ctx: &Context) -> bool {
    ctx.value::<CredentialPresenceKey>().is_some()
}

/// Go `GetExplicitCredential`: is `name` set explicitly, without running
/// side-effecting resolvers (1Password, helpers, Desktop, ChatGPT login)?
pub async fn get_explicit_credential(ctx: &Context, env: &dyn Provider, name: &str) -> bool {
    env.get(&ctx.with_value(CredentialPresenceKey), name)
        .await
        .is_some_and(|v| !v.is_empty())
}

/// Supplies a ChatGPT OAuth access token (Go `chatgpt.AccessToken`).
#[async_trait]
pub trait ChatGPTTokenSource: Send + Sync {
    /// `None` when not logged in or the token could not be obtained.
    async fn access_token(&self, ctx: &Context) -> Option<String>;
}

/// Go `chatgpt.AccessToken`: the stored login, refreshed near expiry.
struct StoreTokenSource;

#[async_trait]
impl ChatGPTTokenSource for StoreTokenSource {
    async fn access_token(&self, ctx: &Context) -> Option<String> {
        crate::chatgpt::access_token(ctx).await.ok()
    }
}

/// Resolves `CHATGPT_OAUTH_TOKEN` from the stored ChatGPT login.
#[derive(Clone)]
pub struct ChatGPTLoginProvider {
    source: Arc<dyn ChatGPTTokenSource>,
}

impl Default for ChatGPTLoginProvider {
    fn default() -> Self {
        ChatGPTLoginProvider {
            source: Arc::new(StoreTokenSource),
        }
    }
}

impl ChatGPTLoginProvider {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_source(source: Arc<dyn ChatGPTTokenSource>) -> Self {
        ChatGPTLoginProvider { source }
    }
}

#[async_trait]
impl Provider for ChatGPTLoginProvider {
    async fn get(&self, ctx: &Context, name: &str) -> Option<String> {
        if name != CHATGPT_TOKEN_ENV_VAR
            || credential_presence_only(ctx)
            || ctx.value::<SkipChatGPTLoginKey>().is_some()
        {
            return None;
        }
        self.source.access_token(ctx).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed;
    #[async_trait]
    impl ChatGPTTokenSource for Fixed {
        async fn access_token(&self, _: &Context) -> Option<String> {
            Some("tok".into())
        }
    }

    #[tokio::test]
    async fn login_provider_respects_context_flags() {
        let p = ChatGPTLoginProvider::with_source(Arc::new(Fixed));
        let ctx = Context::background();
        assert_eq!(
            p.get(&ctx, CHATGPT_TOKEN_ENV_VAR).await.as_deref(),
            Some("tok")
        );
        assert_eq!(p.get(&ctx, "OTHER").await, None);
        assert_eq!(
            p.get(&without_chatgpt_login(&ctx), CHATGPT_TOKEN_ENV_VAR)
                .await,
            None
        );
        assert!(!get_explicit_credential(&ctx, &p, CHATGPT_TOKEN_ENV_VAR).await);

        // The default source reads the process-global credentials store, which
        // other tests point at temp files holding tokens: hold their lock and
        // point it at an empty file so "not logged in" is deterministic.
        let _guard = crate::test_lock::lock().await;
        let dir = tempfile::TempDir::new().expect("tempdir");
        let restore =
            crate::chatgpt::set_credentials_path_for_tests(dir.path().join("chatgpt-auth.json"));
        let got = ChatGPTLoginProvider::new()
            .get(&ctx, CHATGPT_TOKEN_ENV_VAR)
            .await;
        restore();
        assert_eq!(got, None);
    }
}
