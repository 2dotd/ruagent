//! Port of `pkg/environment/multi.go`.

use async_trait::async_trait;
use ruagent_core::Context;

use super::{DynProvider, Provider};

/// Tries providers in order; the first that finds the name wins, even with
/// an empty value.
#[derive(Clone, Default)]
pub struct MultiProvider {
    pub(crate) providers: Vec<DynProvider>,
}

impl MultiProvider {
    pub fn new(providers: Vec<DynProvider>) -> Self {
        MultiProvider { providers }
    }
}

#[async_trait]
impl Provider for MultiProvider {
    async fn get(&self, ctx: &Context, name: &str) -> Option<String> {
        for p in &self.providers {
            if let Some(v) = p.get(ctx, name).await {
                return Some(v);
            }
        }
        None
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use super::super::EnvListProvider;
    use super::*;

    pub struct NeverFound;
    #[async_trait]
    impl Provider for NeverFound {
        async fn get(&self, _: &Context, _: &str) -> Option<String> {
            None
        }
    }

    pub struct AlwaysFound;
    #[async_trait]
    impl Provider for AlwaysFound {
        async fn get(&self, _: &Context, _: &str) -> Option<String> {
            Some("FOUND".into())
        }
    }

    #[tokio::test]
    async fn multi_provider_none() {
        assert_eq!(
            MultiProvider::new(vec![])
                .get(&Context::background(), "TEST1")
                .await,
            None
        );
    }

    #[tokio::test]
    async fn multi_provider_delegate() {
        let p = MultiProvider::new(vec![Arc::new(AlwaysFound), Arc::new(NeverFound)]);
        assert_eq!(
            p.get(&Context::background(), "TEST2").await.as_deref(),
            Some("FOUND")
        );
    }

    #[tokio::test]
    async fn multi_provider_try_in_order() {
        let p = MultiProvider::new(vec![Arc::new(NeverFound), Arc::new(AlwaysFound)]);
        assert_eq!(
            p.get(&Context::background(), "TEST3").await.as_deref(),
            Some("FOUND")
        );
    }

    #[tokio::test]
    async fn multi_provider_empty_value() {
        let p = MultiProvider::new(vec![
            Arc::new(EnvListProvider::new(["MY_VAR="])),
            Arc::new(EnvListProvider::new(["MY_VAR=fallback"])),
        ]);
        assert_eq!(
            p.get(&Context::background(), "MY_VAR").await.as_deref(),
            Some("")
        );
    }
}
