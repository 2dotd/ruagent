//! Port of docker-agent `pkg/runtime/lazy_model_store.go`: a models.dev
//! backed [`ModelStore`] that defers building the store (cache directory,
//! disk I/O) until the first lookup.
//!
//! The store is created with `known_provider` so resolving a model of a
//! user-defined custom provider never triggers an outbound models.dev fetch
//! (Go issue #3165).
//!
//! Deviation: Go wires it in by default when `WithModelStore` is not given;
//! the Rust runtime keeps "no store = unpriced" so builder-only tests never
//! touch the network, and embedders opt in with
//! `with_model_store(Arc::new(LazyModelStore::new(None)))`. The platform
//! store is synchronous (it may fetch), so lookups run on the blocking pool.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use ruagent_core::provider::ModelId;
use ruagent_core::{Context, Error, Result};
use ruagent_platform::modelsdev::types::Database;
use ruagent_platform::modelsdev::{self, Fallback, StoreOptions};

use super::local::{ModelCost, ModelDefinition, ModelStore};

fn err(msg: impl Into<String>) -> Error {
    Error::Other(anyhow::anyhow!(msg.into()))
}

/// Go `lazyModelStore`. Each runtime gets its own store; the once only
/// defers construction, it does not share catalogue state across runtimes.
pub struct LazyModelStore {
    st: OnceLock<std::result::Result<modelsdev::Store, String>>,
    fallback: Option<Fallback>,
}

impl LazyModelStore {
    /// `fallback` is Go `WithModelsDevFallback`: the catalogue used when
    /// neither the cache nor models.dev can provide one.
    pub fn new(fallback: Option<Fallback>) -> Self {
        Self {
            st: OnceLock::new(),
            fallback,
        }
    }

    /// Go `lazyModelStore.load`.
    fn load(&self) -> Result<modelsdev::Store> {
        self.st
            .get_or_init(|| {
                modelsdev::new_store(StoreOptions {
                    fallback: self.fallback.clone(),
                    known_provider: Some(Arc::new(ruagent_platform::catalog::is_known_provider)),
                    ..Default::default()
                })
            })
            .clone()
            .map_err(err)
    }

    /// Go `lazyModelStore.GetDatabase`.
    pub async fn get_database(&self, _ctx: &Context) -> Result<Arc<Database>> {
        let st = self.load()?;
        tokio::task::spawn_blocking(move || st.get_database())
            .await
            .map_err(|e| err(e.to_string()))?
            .map_err(err)
    }

    /// Go `lazyModelStore.Refresh`: a forced catalogue fetch.
    pub async fn refresh(&self, _ctx: &Context) -> Result<()> {
        let st = self.load()?;
        tokio::task::spawn_blocking(move || st.refresh())
            .await
            .map_err(|e| err(e.to_string()))?
            .map_err(err)
    }
}

#[async_trait]
impl ModelStore for LazyModelStore {
    /// Go `lazyModelStore.GetModel`, narrowed to the runtime's
    /// [`ModelDefinition`].
    async fn get_model(&self, _ctx: &Context, id: &ModelId) -> Result<ModelDefinition> {
        let st = self.load()?;
        let id = modelsdev::new_id(&id.provider, &id.model);
        let m = tokio::task::spawn_blocking(move || st.get_model(&id))
            .await
            .map_err(|e| err(e.to_string()))?
            .map_err(err)?;
        Ok(ModelDefinition {
            name: m.name,
            context_limit: m.limit.context,
            cost: m.cost.map(|c| ModelCost {
                input: c.input,
                output: c.output,
                cache_read: c.cache_read,
                cache_write: c.cache_write,
            }),
        })
    }
}
