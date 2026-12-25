//! Port of `pkg/tools/capabilities.go`, `named.go`, `merge.go`, `status.go`,
//! `catalog.go` interfaces. Each Go optional interface is a small trait,
//! discovered through `ToolSet::provide` (see [`crate::provide_caps!`]).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::Result;

use crate::elicitation::ElicitationHandler;

/// Go `Startable`: toolsets needing initialization before use.
#[async_trait]
pub trait Startable: Send + Sync {
    async fn start(&self, ctx: &Context) -> Result<()>;
    async fn stop(&self, ctx: &Context) -> Result<()>;
}

/// Go `Runnable`: background work with no startup handshake. `run` blocks
/// until `ctx` is cancelled and joins all work before returning.
#[async_trait]
pub trait Runnable: Send + Sync {
    async fn run(&self, ctx: Context);
}

/// Go `StartReporter`: live started state independent of the wrapper latch.
#[async_trait]
pub trait StartReporter: Send + Sync {
    async fn is_started(&self) -> bool;
}

/// Go `Restartable`.
#[async_trait]
pub trait Restartable: Send + Sync {
    async fn restart(&self, ctx: &Context) -> Result<()>;
}

/// Go `Instructable`.
pub trait Instructable: Send + Sync {
    fn instructions(&self) -> String;
}

/// Go `Named`.
pub trait Named: Send + Sync {
    fn name(&self) -> String;
}

/// Go `Describer`: user-visible, secret-free description.
pub trait Describer: Send + Sync {
    fn describe(&self) -> String;
}

/// Go `Kinder`: short display classification ("MCP", "LSP").
pub trait Kinder: Send + Sync {
    fn kind(&self) -> String;
}

/// Go `Elicitable`.
pub trait Elicitable: Send + Sync {
    fn set_elicitation_handler(&self, handler: Option<ElicitationHandler>);
}

pub type OAuthSuccessHandler = Arc<dyn Fn() + Send + Sync>;

/// Go `OAuthCapable`.
pub trait OAuthCapable: Send + Sync {
    fn set_oauth_success_handler(&self, handler: Option<OAuthSuccessHandler>);
    fn set_managed_oauth(&self, managed: bool);
    fn set_unmanaged_oauth_redirect_uri(&self, uri: &str);
}

/// Go `Catalog`: tools reached through provider-native tool search.
#[async_trait]
pub trait Catalog: Send + Sync {
    async fn catalog_tools(&self, ctx: &Context) -> Result<Vec<Tool>>;
}

/// Go `io.Closer` as checked by `Dispose`: construction-time resources
/// released once, whether or not the toolset ever started.
#[async_trait]
pub trait Closer: Send + Sync {
    async fn close(&self) -> Result<()>;
}

pub type Unsubscribe = Box<dyn Fn() + Send + Sync>;

/// Go `ChangeSubscriber`. Handlers must not block.
pub trait ChangeSubscriber: Send + Sync {
    fn subscribe_tools_changed(&self, handler: Arc<dyn Fn() + Send + Sync>) -> Unsubscribe;
}

/// Go `MergeSibling`.
#[derive(Clone)]
pub struct MergeSibling {
    pub raw: Arc<dyn ToolSet>,
    pub wrapped: Arc<dyn ToolSet>,
}

/// Go `Mergeable`.
pub trait Mergeable: Send + Sync {
    fn merge_key(&self) -> String;
    fn merge(&self, siblings: Vec<MergeSibling>) -> Arc<dyn ToolSet>;
}

/// Implements the body of `ToolSet::provide` for the listed capabilities:
/// `provide_caps!(self, cap, dyn Named, dyn Startable, Self)`.
#[macro_export]
macro_rules! provide_caps {
    ($self:ident, $cap:ident $(, $t:ty)* $(,)?) => {{
        $(
            if $cap == ::std::any::TypeId::of::<::std::sync::Arc<$t>>() {
                let a: ::std::sync::Arc<$t> = $self.clone();
                return Some(Box::new(a));
            }
        )*
        None
    }};
}

type Callback<T> = Arc<dyn Fn(&T) + Send + Sync>;

struct SubsInner<T> {
    subs: HashMap<u64, Callback<T>>,
    next_id: u64,
}

/// Go `Subscribers[T]`: fan-out registry; `notify` calls callbacks outside
/// the lock so they may (un)subscribe re-entrantly.
pub struct Subscribers<T> {
    inner: Arc<Mutex<SubsInner<T>>>,
}

impl<T> Default for Subscribers<T> {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SubsInner {
                subs: HashMap::new(),
                next_id: 0,
            })),
        }
    }
}

impl<T: 'static> Subscribers<T> {
    /// Returns an idempotent unsubscribe. `None` registers nothing.
    pub fn subscribe(&self, cb: Option<Callback<T>>) -> Unsubscribe {
        let Some(cb) = cb else { return Box::new(|| {}) };
        let id = {
            let mut g = self.inner.lock().unwrap();
            let id = g.next_id;
            g.next_id += 1;
            g.subs.insert(id, cb);
            id
        };
        let inner = Arc::downgrade(&self.inner);
        Box::new(move || {
            if let Some(inner) = inner.upgrade() {
                inner.lock().unwrap().subs.remove(&id);
            }
        })
    }

    pub fn notify(&self, v: &T) {
        let mut snapshot: Vec<(u64, Callback<T>)> = self
            .inner
            .lock()
            .unwrap()
            .subs
            .iter()
            .map(|(k, v)| (*k, v.clone()))
            .collect();
        // Deterministic order (Go map order is random; tests don't rely on it).
        snapshot.sort_by_key(|(k, _)| *k);
        for (_, cb) in snapshot {
            cb(v);
        }
    }
}

/// Go `ChangeSubscribers`.
#[derive(Default)]
pub struct ChangeSubscribers {
    subs: Subscribers<()>,
}

impl ChangeSubscribers {
    pub fn subscribe(&self, handler: Option<Arc<dyn Fn() + Send + Sync>>) -> Unsubscribe {
        match handler {
            None => Box::new(|| {}),
            Some(h) => self.subs.subscribe(Some(Arc::new(move |_: &()| h()))),
        }
    }

    pub fn notify(&self) {
        self.subs.notify(&());
    }
}

/// Go `GetInstructions`.
pub fn get_instructions(ts: &Arc<dyn ToolSet>) -> String {
    crate::graph::as_::<dyn Instructable>(ts)
        .map(|i| i.instructions())
        .unwrap_or_default()
}

/// Go `ConfigureHandlers`: sets handlers throughout a toolset graph.
pub fn configure_handlers(
    ts: &Arc<dyn ToolSet>,
    elicit: Option<ElicitationHandler>,
    oauth: Option<OAuthSuccessHandler>,
    managed_oauth: bool,
    unmanaged_redirect_uri: &str,
) {
    for e in crate::graph::find_all::<dyn Elicitable>(ts) {
        e.set_elicitation_handler(elicit.clone());
    }
    for o in crate::graph::find_all::<dyn OAuthCapable>(ts) {
        o.set_oauth_success_handler(oauth.clone());
        o.set_managed_oauth(managed_oauth);
        o.set_unmanaged_oauth_redirect_uri(unmanaged_redirect_uri);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn subscribers_fan_out_and_unsubscribe() {
        let subs = Subscribers::<i32>::default();
        let got1 = Arc::new(Mutex::new(Vec::new()));
        let got2 = Arc::new(Mutex::new(Vec::new()));
        let (g1, g2) = (got1.clone(), got2.clone());
        let unsub1 = subs.subscribe(Some(Arc::new(move |v: &i32| g1.lock().unwrap().push(*v))));
        let unsub2 = subs.subscribe(Some(Arc::new(move |v: &i32| g2.lock().unwrap().push(*v))));
        subs.notify(&1);
        unsub1();
        unsub1();
        subs.notify(&2);
        unsub2();
        subs.notify(&3);
        assert_eq!(*got1.lock().unwrap(), vec![1]);
        assert_eq!(*got2.lock().unwrap(), vec![1, 2]);
    }

    #[test]
    fn subscribers_nil_callback_is_noop() {
        let subs = Subscribers::<i32>::default();
        let unsub = subs.subscribe(None);
        subs.notify(&1);
        unsub();
    }

    #[test]
    fn subscribers_reentrant_from_callback() {
        let subs = Arc::new(Subscribers::<()>::default());
        let calls = Arc::new(AtomicUsize::new(0));
        let unsub_slot: Arc<Mutex<Option<Unsubscribe>>> = Arc::new(Mutex::new(None));
        let (s, c, u) = (subs.clone(), calls.clone(), unsub_slot.clone());
        let unsub = subs.subscribe(Some(Arc::new(move |_: &()| {
            c.fetch_add(1, Ordering::SeqCst);
            if let Some(f) = u.lock().unwrap().take() {
                f();
            }
            let c2 = c.clone();
            std::mem::forget(s.subscribe(Some(Arc::new(move |_: &()| {
                c2.fetch_add(10, Ordering::SeqCst);
            }))));
        })));
        *unsub_slot.lock().unwrap() = Some(unsub);
        subs.notify(&());
        subs.notify(&());
        assert_eq!(calls.load(Ordering::SeqCst), 11);
    }

    #[test]
    fn subscribers_concurrent_subscribe_notify() {
        let subs = Arc::new(Subscribers::<i32>::default());
        let mut hs = Vec::new();
        for _ in 0..50 {
            let s = subs.clone();
            hs.push(std::thread::spawn(move || {
                s.subscribe(Some(Arc::new(|_: &i32| {})))()
            }));
            let s = subs.clone();
            hs.push(std::thread::spawn(move || s.notify(&1)));
        }
        for h in hs {
            h.join().unwrap();
        }
    }

    #[test]
    fn change_subscribers() {
        let subs = ChangeSubscribers::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let unsub = subs.subscribe(Some(Arc::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
        })));
        let noop = subs.subscribe(None);
        subs.notify();
        unsub();
        noop();
        subs.notify();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
