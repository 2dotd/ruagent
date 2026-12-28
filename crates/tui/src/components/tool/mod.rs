//! Port of `pkg/tui/components/tool` (`factory.go` and friends):
//! instance-scoped tool renderer selection and the generic/API views.
//!
//! The builtin renderer bundle (`defaults.go`) lands once every
//! component is ported; increment 2 so far carries the first twelve
//! components (batch A: codemode, directorytree, handoff, listdirectory,
//! readfile, writefile; batch B: plantool, readmultiplefiles,
//! searchfilescontent, todotool, transfertask; batch C: shell).
//! Remaining: the editfile component view (batch D lands its `wordiff`
//! tokenizer first).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use crate::animation::Runtime;
use crate::core::layout::Model;
use crate::service::SessionStateReader;
use crate::types::Message;

pub mod api;
mod inline_images;
pub mod defaulttool;

// Increment 2 builtin components (the `defaults` bundle that registers
// them lands once every component is ported).
pub mod codemode;
pub mod defaults;
pub mod directorytree;
pub mod editfile;
pub mod handoff;
pub mod listdirectory;
pub mod plantool;
pub mod readfile;
pub mod readmultiplefiles;
pub mod searchfilescontent;
pub mod shell;
pub mod todotool;
pub mod transfertask;
pub mod userprompt;
pub mod writefile;

#[cfg(test)]
mod tests;

/// Go's `Builder`: constructs a view without starting its Init
/// command. Deviation: Go's builders may return a nil `layout.Model`
/// (the factory then falls back to the generic renderer); Rust models
/// that as `Option`. The builtin builders always return `Some`.
pub type Builder = Arc<
    dyn Fn(Arc<Runtime>, Arc<Mutex<Message>>, Arc<dyn SessionStateReader>) -> Option<Box<dyn Model>>
        + Send
        + Sync,
>;

/// Go's `Registry`: resolves exact names, then `category:<name>`, then
/// the generic fallback. At each tier custom renderers take precedence
/// over builtins. Registries are independent and safe for concurrent
/// registration and lookup; do not copy them.
#[derive(Default)]
pub struct Registry {
    inner: RwLock<RegistryInner>,
}

#[derive(Default)]
struct RegistryInner {
    builtins: HashMap<String, Builder>,
    custom: HashMap<String, Builder>,
    invalidators: Vec<Arc<dyn Fn() + Send + Sync>>,
}

impl Registry {
    /// Go's `NewRegistry`: includes only API rendering. Import
    /// `tool::defaults` for the full bundle (next increment).
    pub fn new() -> Self {
        let registry = Self::default();
        let builder: Builder = Arc::new(|ar, msg, ss| Some(api::new(ar, msg, ss)));
        registry.register_builtin(ruagent_tools::builtin::fetch::TOOL_NAME_FETCH, builder.clone());
        registry.register_builtin("category:api", builder);
        registry
    }

    /// Go's `(*Registry).Register`: a custom renderer for `key`.
    pub fn register(&self, key: &str, builder: Builder) {
        let mut inner = self.inner.write().expect("tool registry lock");
        inner.custom.insert(key.to_string(), builder);
    }

    /// Go's `(*Registry).RegisterBuiltin`.
    pub fn register_builtin(&self, key: &str, builder: Builder) {
        let mut inner = self.inner.write().expect("tool registry lock");
        inner.builtins.insert(key.to_string(), builder);
    }

    /// Go's `(*Registry).RegisterCacheInvalidator`: adds a theme-change
    /// hook for a renderer's shared caches.
    pub fn register_cache_invalidator(&self, invalidate: Arc<dyn Fn() + Send + Sync>) {
        self.inner
            .write()
            .expect("tool registry lock")
            .invalidators
            .push(invalidate);
    }

    /// Go's `(*Registry).InvalidateCaches`: runs the theme-change hooks.
    /// Hooks added during invalidation run on the next pass (the hook
    /// list is snapshotted before any hook runs, so re-entrant
    /// registration cannot deadlock).
    pub fn invalidate_caches(&self) {
        let invalidators = self
            .inner
            .read()
            .expect("tool registry lock")
            .invalidators
            .clone();
        for invalidate in invalidators {
            invalidate();
        }
    }

    /// Go's `(*Registry).resolve`: custom renderers take precedence
    /// over builtins for the same key.
    fn resolve(&self, key: &str) -> Option<Builder> {
        let inner = self.inner.read().expect("tool registry lock");
        inner
            .custom
            .get(key)
            .or_else(|| inner.builtins.get(key))
            .cloned()
    }

    /// Go's `(*Registry).New`: exact name, then `category:<name>`, then
    /// the generic fallback; a builder returning `None` (Go: nil model)
    /// falls through to the generic renderer without trying the next
    /// tier. Inline images wrap the resolved view.
    ///
    /// Deviation: named `new_view` because `Registry::new` is the
    /// constructor mapping to Go's `NewRegistry`.
    pub fn new_view(
        &self,
        ar: Arc<Runtime>,
        msg: Arc<Mutex<Message>>,
        session_state: Arc<dyn SessionStateReader>,
    ) -> Box<dyn Model> {
        let (name, category, images) = {
            let msg = msg.lock().expect("tool message lock");
            (
                msg.tool_call.function.name.clone(),
                msg.tool_definition.category.clone(),
                msg.images.clone(),
            )
        };

        let view: Option<Box<dyn Model>> = match self.resolve(&name) {
            Some(builder) => builder(ar.clone(), msg.clone(), session_state.clone()),
            None => {
                if category.is_empty() {
                    None
                } else {
                    self.resolve(&format!("category:{category}"))
                        .and_then(|builder| builder(ar.clone(), msg.clone(), session_state.clone()))
                }
            }
        };

        let view = view.unwrap_or_else(|| defaulttool::new(ar, msg, session_state.clone()));
        inline_images::with_inline_images(view, images, session_state)
    }
}

/// Go's `tool.New`: returns a generic/API view without the optional
/// builtin bundle.
pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    Registry::new().new_view(ar, msg, session_state)
}
