//! Port of `pkg/environment/onepassword.go`: resolves `op://` values via the
//! 1Password CLI, once per reference (singleflight + cache).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_core::Context;

use super::chatgpt::credential_presence_only;
use super::cmd_provider::{lookup_binary, run_command};
use super::{DynProvider, Provider};

const ONE_PASSWORD_PREFIX: &str = "op://";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("op (1Password CLI) is not installed")]
pub struct OnePasswordNotAvailableError;

/// Resolves an `op://` reference (Go's `resolve` func field).
#[async_trait]
pub trait Resolver: Send + Sync {
    async fn resolve(&self, ctx: &Context, reference: &str) -> Option<String>;
}

struct OpCli;

#[async_trait]
impl Resolver for OpCli {
    async fn resolve(&self, ctx: &Context, reference: &str) -> Option<String> {
        let Some(path) = lookup_binary("op") else {
            tracing::warn!(
                "Cannot resolve 1Password secret reference: {OnePasswordNotAvailableError}"
            );
            return None;
        };
        run_command(
            ctx,
            "1password",
            &path.to_string_lossy(),
            &["read".into(), reference.into()],
        )
        .await
    }
}

/// Wraps a provider, replacing `op://` values with the resolved secret. A
/// failed resolution yields `Some("")` (still found) and is cached, unless the
/// context was cancelled.
#[derive(Clone)]
pub struct OnePasswordProvider {
    provider: DynProvider,
    resolver: Arc<dyn Resolver>,
    cache: Arc<Mutex<HashMap<String, String>>>,
    inflight: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

impl OnePasswordProvider {
    pub fn new(provider: DynProvider) -> Self {
        Self::with_resolver(provider, Arc::new(OpCli))
    }

    pub fn with_resolver(provider: DynProvider, resolver: Arc<dyn Resolver>) -> Self {
        OnePasswordProvider {
            provider,
            resolver,
            cache: Default::default(),
            inflight: Default::default(),
        }
    }

    pub fn set_resolver(&mut self, resolver: Arc<dyn Resolver>) {
        self.resolver = resolver;
    }

    fn cached(&self, reference: &str) -> Option<String> {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(reference)
            .cloned()
    }

    async fn resolve_cached(&self, ctx: &Context, reference: &str) -> String {
        if let Some(v) = self.cached(reference) {
            return v;
        }
        let gate = self
            .inflight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(reference.to_string())
            .or_default()
            .clone();
        let _held = gate.lock().await;
        if let Some(v) = self.cached(reference) {
            return v;
        }
        let value = match self.resolver.resolve(ctx, reference).await {
            Some(v) => v,
            None => {
                tracing::warn!("Failed to resolve 1Password secret reference; using empty value");
                if ctx.is_cancelled() {
                    return String::new();
                }
                String::new()
            }
        };
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(reference.to_string(), value.clone());
        value
    }
}

#[async_trait]
impl Provider for OnePasswordProvider {
    async fn get(&self, ctx: &Context, name: &str) -> Option<String> {
        let value = self.provider.get(ctx, name).await?;
        if !value.starts_with(ONE_PASSWORD_PREFIX) || credential_presence_only(ctx) {
            return Some(value);
        }
        Some(self.resolve_cached(ctx, &value).await)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::super::{get_explicit_credential, new_chain, MapEnvProvider, ENV_OVERRIDE_PREFIX};
    use super::*;

    struct FnResolver<F>(F);
    #[async_trait]
    impl<F: Fn(&Context, &str) -> Option<String> + Send + Sync> Resolver for FnResolver<F> {
        async fn resolve(&self, ctx: &Context, reference: &str) -> Option<String> {
            (self.0)(ctx, reference)
        }
    }

    fn provider(
        stored: &[(&str, &str)],
        r: impl Fn(&Context, &str) -> Option<String> + Send + Sync + 'static,
    ) -> OnePasswordProvider {
        OnePasswordProvider::with_resolver(
            Arc::new(MapEnvProvider::new(stored.iter().copied())),
            Arc::new(FnResolver(r)),
        )
    }

    #[tokio::test]
    async fn get_cases() {
        let ctx = Context::background();
        let seen = Arc::new(Mutex::new(String::new()));
        let s = seen.clone();
        let ok = move |_: &Context, r: &str| {
            *s.lock().unwrap() = r.to_string();
            Some("resolved-secret".to_string())
        };
        let p = provider(&[("API_KEY", "plain-secret")], ok.clone());
        assert_eq!(
            p.get(&ctx, "API_KEY").await.as_deref(),
            Some("plain-secret")
        );
        let p = provider(&[("API_KEY", "op://vault/item/field")], ok.clone());
        assert_eq!(
            p.get(&ctx, "API_KEY").await.as_deref(),
            Some("resolved-secret")
        );
        assert_eq!(*seen.lock().unwrap(), "op://vault/item/field");
        let p = provider(&[], ok);
        assert_eq!(p.get(&ctx, "API_KEY").await, None);
        let p = provider(&[("API_KEY", "op://vault/item/field")], |_, _| None);
        assert_eq!(p.get(&ctx, "API_KEY").await.as_deref(), Some(""));
    }

    #[tokio::test]
    async fn caches_resolved_and_failed() {
        for result in [Some("resolved-secret"), None] {
            let calls = Arc::new(AtomicUsize::new(0));
            let c = calls.clone();
            let p = provider(&[("API_KEY", "op://vault/item/field")], move |_, _| {
                c.fetch_add(1, Ordering::SeqCst);
                result.map(String::from)
            });
            for _ in 0..3 {
                assert_eq!(
                    p.get(&Context::background(), "API_KEY").await.as_deref(),
                    Some(result.unwrap_or(""))
                );
            }
            assert_eq!(calls.load(Ordering::SeqCst), 1);
        }
    }

    #[tokio::test]
    async fn does_not_cache_cancelled_failures() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let p = provider(&[("API_KEY", "op://vault/item/field")], move |ctx, _| {
            c.fetch_add(1, Ordering::SeqCst);
            (!ctx.is_cancelled()).then(|| "resolved-secret".to_string())
        });
        let cancelled = Context::background();
        cancelled.cancel.cancel();
        assert_eq!(p.get(&cancelled, "API_KEY").await.as_deref(), Some(""));
        assert_eq!(
            p.get(&Context::background(), "API_KEY").await.as_deref(),
            Some("resolved-secret")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_lookups() {
        let calls = Arc::new(Mutex::new(HashMap::<String, usize>::new()));
        let c = calls.clone();
        let p = provider(
            &[("A", "op://vault/a/field"), ("B", "op://vault/b/field")],
            move |_, r| {
                *c.lock().unwrap().entry(r.to_string()).or_default() += 1;
                std::thread::sleep(std::time::Duration::from_millis(5));
                Some(format!("value-for-{r}"))
            },
        );
        let mut tasks = Vec::new();
        for _ in 0..20 {
            for (k, want) in [
                ("A", "value-for-op://vault/a/field"),
                ("B", "value-for-op://vault/b/field"),
            ] {
                let p = p.clone();
                tasks.push(tokio::spawn(async move {
                    assert_eq!(
                        p.get(&Context::background(), k).await.as_deref(),
                        Some(want)
                    );
                }));
            }
        }
        for t in tasks {
            t.await.unwrap();
        }
        let calls = calls.lock().unwrap();
        assert_eq!(calls["op://vault/a/field"], 1);
        assert_eq!(calls["op://vault/b/field"], 1);
    }

    #[tokio::test]
    async fn explicit_credential_does_not_resolve() {
        let mut env = new_chain(vec![Arc::new(MapEnvProvider::new([(
            format!("{ENV_OVERRIDE_PREFIX}TEST_TOKEN"),
            "op://test/item/field",
        )]))]);
        env.set_resolver(Arc::new(FnResolver(
            |_: &Context, _: &str| -> Option<String> {
                panic!("a credential presence check must not resolve the reference")
            },
        )));
        assert!(get_explicit_credential(&Context::background(), &env, "TEST_TOKEN").await);
    }
}
