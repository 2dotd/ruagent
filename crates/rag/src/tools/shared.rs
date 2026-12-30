//! Port of `tools/builtin/rag/shared.go`: every reference to one RAG
//! definition runs a single index, watcher and embedding queue.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use ruagent_config::latest::RAGConfig;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::Context;
use ruagent_tools::capabilities::{Instructable, Named, Startable, Subscribers, Unsubscribe};

use super::rag::RagToolSet;
use crate::errors::{into_core, Result};
use crate::seams::RuntimeConfig;
use crate::strategy::{abs_path, eval_symlinks};
use crate::types::{Event, EventCallback, EventForwarder, EventSubscriber};

/// Every input that builds a manager. The env provider and registry are
/// compared by identity so credentials are never shared across sources.
/// The default (empty config) key never shares.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct SharedKey {
    config: String,
    env: usize,
    registry: usize,
}

impl SharedKey {
    #[cfg(test)]
    pub(crate) fn named(config: &str) -> Self {
        Self {
            config: config.into(),
            ..Default::default()
        }
    }

    fn shareable(&self) -> bool {
        !self.config.is_empty()
    }
}

fn arc_addr<T: ?Sized>(a: &Arc<T>) -> usize {
    Arc::as_ptr(a) as *const () as usize
}

/// Go `sharedKeyFor`. Env and registry are identified by their `Arc`
/// address (Go: interface identity; an unset env falls back to the OS env).
pub fn shared_key_for(
    rag_name: &str,
    rag_cfg: &RAGConfig,
    parent_dir: &str,
    rc: &RuntimeConfig,
) -> Option<SharedKey> {
    let mut dir = PathBuf::from(abs_path(parent_dir));
    if let Some(r) = eval_symlinks(&dir) {
        dir = r;
    }
    let fingerprint = serde_json::to_string(&serde_json::json!({
        "Name": rag_name,
        "ParentDir": dir.to_string_lossy(),
        "Gateway": rc.models_gateway,
        "RAG": rag_cfg,
        "Models": rc.models,
        "Providers": rc.providers,
    }))
    .ok()?;
    Some(SharedKey {
        config: fingerprint,
        env: rc.env_provider.as_ref().map(arc_addr).unwrap_or_default(),
        registry: rc
            .provider_registry
            .as_ref()
            .map(arc_addr)
            .unwrap_or_default(),
    })
}

/// A started toolset serving every reference that acquired it.
pub(crate) struct SharedEntry {
    pub(crate) ts: Arc<RagToolSet>,
    refs: Mutex<usize>,
    /// Serializes Start and Stop of `ts`; holds `started`.
    life: tokio::sync::Mutex<bool>,
}

impl SharedEntry {
    async fn start(&self, ctx: &Context) -> Result<()> {
        let mut started = self.life.lock().await;
        if *started {
            return Ok(());
        }
        // Session-ID clearing (Go httpclient.ContextWithSessionID(ctx, "")) is
        // pending: no session-ID context value exists in ruagent yet.
        self.ts.do_start(ctx).await?;
        *started = true;
        Ok(())
    }

    async fn stop(&self) -> Result<()> {
        let mut started = self.life.lock().await;
        if !*started {
            return Ok(());
        }
        *started = false;
        self.ts.do_stop().await
    }
}

/// Go `sharedRegistry`.
#[derive(Default)]
pub struct SharedRegistry {
    entries: Mutex<HashMap<SharedKey, Arc<SharedEntry>>>,
}

static DEFAULT: LazyLock<Arc<SharedRegistry>> = LazyLock::new(Default::default);

pub(crate) fn default_registry() -> Arc<SharedRegistry> {
    DEFAULT.clone()
}

impl SharedRegistry {
    /// Go `newSharedRegistry`.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn acquire(&self, key: &SharedKey, own: &Arc<RagToolSet>) -> Arc<SharedEntry> {
        let mut g = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let e = g
            .entry(key.clone())
            .or_insert_with(|| {
                Arc::new(SharedEntry {
                    ts: own.clone(),
                    refs: Mutex::new(0),
                    life: tokio::sync::Mutex::new(false),
                })
            })
            .clone();
        *e.refs.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        e
    }

    /// Drops one reference; true when it was the last.
    fn release(&self, key: &SharedKey, e: &Arc<SharedEntry>) -> bool {
        let mut g = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let mut refs = e.refs.lock().unwrap_or_else(|e| e.into_inner());
        *refs -= 1;
        if *refs > 0 {
            return false;
        }
        if g.get(key).is_some_and(|cur| Arc::ptr_eq(cur, e)) {
            g.remove(key);
        }
        true
    }

    fn serving(&self, key: &SharedKey, ts: &Arc<RagToolSet>) -> bool {
        let g = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        g.get(key).is_some_and(|e| Arc::ptr_eq(&e.ts, ts))
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.lock().unwrap().is_empty()
    }
}

#[derive(Default)]
struct Life {
    unsub_target: Option<Unsubscribe>,
    own_started: bool,
    own_stopped: bool,
}

/// Go `sharedToolSet`: one agent's reference to a possibly shared toolset.
/// The first reference to start installs its own toolset; later ones attach.
pub struct SharedToolSet {
    reg: Arc<SharedRegistry>,
    pub(crate) key: SharedKey,
    own: Arc<RagToolSet>,
    /// Serializes Start/Stop (which may block on indexing).
    life: tokio::sync::Mutex<Life>,
    /// Only guards the entry, so Tools never waits for indexing.
    entry: Mutex<Option<Arc<SharedEntry>>>,
    subscribers: Arc<Subscribers<Event>>,
    legacy: Mutex<Option<Unsubscribe>>,
}

impl SharedToolSet {
    /// Go `newSharedToolSet`.
    pub fn new(reg: Arc<SharedRegistry>, key: SharedKey, own: RagToolSet) -> Arc<Self> {
        Arc::new(Self {
            reg,
            key,
            own: Arc::new(own),
            life: tokio::sync::Mutex::new(Life::default()),
            entry: Mutex::new(None),
            subscribers: Arc::new(Subscribers::default()),
            legacy: Mutex::new(None),
        })
    }

    pub(crate) fn current_entry(&self) -> Option<Arc<SharedEntry>> {
        self.entry.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The toolset actually initialized (an attached reference never indexed its own).
    pub(crate) fn target(&self) -> Arc<RagToolSet> {
        self.current_entry()
            .map(|e| e.ts.clone())
            .unwrap_or_else(|| self.own.clone())
    }

    fn forward_from(&self, life: &mut Life, ts: &RagToolSet) {
        let subs = self.subscribers.clone();
        life.unsub_target = Some(ts.subscribe(Arc::new(move |e: &Event| subs.notify(e))));
    }

    pub async fn do_start(&self, ctx: &Context) -> Result<()> {
        let mut life = self.life.lock().await;
        if self.current_entry().is_some() || life.own_started {
            return Ok(());
        }
        if !self.key.shareable() {
            self.own.do_start(ctx).await?;
            life.own_started = true;
            let own = self.own.clone();
            self.forward_from(&mut life, &own);
            return Ok(());
        }
        let e = self.reg.acquire(&self.key, &self.own);
        if let Err(err) = e.start(ctx).await {
            self.reg.release(&self.key, &e);
            return Err(err);
        }
        // Go `setEntry`.
        *self.entry.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.clone());
        self.forward_from(&mut life, &e.ts);
        Ok(())
    }

    pub async fn do_stop(&self) -> Result<()> {
        let mut life = self.life.lock().await;
        if let Some(u) = life.unsub_target.take() {
            u();
        }
        let mut err = None;
        let entry = self.entry.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(e) = entry {
            if self.reg.release(&self.key, &e) {
                if let Err(x) = e.stop().await {
                    err = Some(x);
                }
                if Arc::ptr_eq(&e.ts, &self.own) {
                    life.own_stopped = true;
                    return err.map_or(Ok(()), Err);
                }
            }
        }
        if life.own_stopped {
            return err.map_or(Ok(()), Err);
        }
        // Still backing other references: the entry closes it on last release.
        life.own_stopped = true;
        if self.reg.serving(&self.key, &self.own) {
            return err.map_or(Ok(()), Err);
        }
        life.own_started = false;
        let own_err = self.own.do_stop().await.err();
        match (err, own_err) {
            (Some(a), Some(b)) => Err(anyhow::anyhow!("{a}\n{b}")),
            (Some(a), None) | (None, Some(a)) => Err(a),
            (None, None) => Ok(()),
        }
    }
}

#[async_trait]
impl ToolSet for SharedToolSet {
    async fn tools(&self, ctx: &Context) -> ruagent_core::Result<Vec<Tool>> {
        self.target().tools(ctx).await
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(
            self,
            cap,
            dyn Startable,
            dyn Instructable,
            dyn Named,
            dyn EventForwarder,
            dyn EventSubscriber,
            Self
        )
    }
}

#[async_trait]
impl Startable for SharedToolSet {
    async fn start(&self, ctx: &Context) -> ruagent_core::Result<()> {
        self.do_start(ctx).await.map_err(into_core)
    }
    async fn stop(&self, _: &Context) -> ruagent_core::Result<()> {
        self.do_stop().await.map_err(into_core)
    }
}

impl Instructable for SharedToolSet {
    fn instructions(&self) -> String {
        self.own.instructions_text()
    }
}

impl Named for SharedToolSet {
    fn name(&self) -> String {
        self.own.name().to_string()
    }
}

impl EventForwarder for SharedToolSet {
    fn name(&self) -> String {
        self.own.name().to_string()
    }
    fn set_event_callback(&self, callback: Option<EventCallback>) {
        let mut g = self.legacy.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(u) = g.take() {
            u();
        }
        *g = Some(self.subscribers.subscribe(callback));
    }
}

impl EventSubscriber for SharedToolSet {
    fn name(&self) -> String {
        self.own.name().to_string()
    }
    fn subscribe_events(&self, callback: EventCallback) -> Unsubscribe {
        self.subscribers.subscribe(Some(callback))
    }
}
