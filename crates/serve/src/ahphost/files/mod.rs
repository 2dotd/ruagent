//! Port of `pkg/ahphost/files` (`files.go`): serves the host's file
//! system — the resource* commands and resource watches.
//!
//! Deviations (ledger in `docs/port/serve-ahphost.md`):
//! - **F-1** resource watches poll the file system ([`watch`]): fsnotify's
//!   counterpart (`notify`) is not a dependency of this crate.
//! - **F-2** `mime.TypeByExtension` knows Go's built-in table only, not the
//!   system mime.types files Go also loads.
//! - **F-3** file system errors without a Go `*fs.PathError` counterpart
//!   (rename's `*LinkError`) are invalid params rather than internal errors.

use std::sync::{Arc, Mutex};

use serde::Serialize;

use super::protocol::{Hub, Server};
use super::trust::Trust;

mod resource_writes;
mod resources;
mod watch;

#[cfg(test)]
mod resource_writes_tests;
#[cfg(test)]
mod resources_tests;

/// Go `FolderPolicy`: says where writes may go.
pub trait FolderPolicy: Send + Sync {
    fn allows(&self, dir: &str) -> bool;
}

impl FolderPolicy for Trust {
    fn allows(&self, dir: &str) -> bool {
        Trust::allows(self, dir)
    }
}

/// Go `Files`.
pub struct Files {
    hub: Arc<Hub>,
    trust: Arc<dyn FolderPolicy>,
    /// Serializes changes to the file system.
    writes: Mutex<()>,
}

/// Go's `struct{}` result: encodes as `{}`.
#[derive(Debug, Default, Serialize)]
struct Empty {}

impl Files {
    /// Go `New`.
    pub fn new(hub: Arc<Hub>, trust: Arc<dyn FolderPolicy>) -> Arc<Self> {
        Arc::new(Self {
            hub,
            trust,
            writes: Mutex::new(()),
        })
    }

    /// Go `Files.Register`.
    pub fn register(self: &Arc<Self>, s: &Server) {
        s.handle_query("resourceList", |_, p| async move {
            resources::resource_list(p)
        });
        s.handle_query("resourceResolve", |_, p| async move {
            resources::resource_resolve(p)
        });
        s.handle_query("resourceRead", |_, p| async move {
            resources::resource_read(p)
        });
        let f = self.clone();
        s.handle_query("resourceRequest", move |_, p| {
            let f = f.clone();
            async move { f.resource_request(p) }
        });
        let f = self.clone();
        s.handle("resourceWrite", move |_, p| {
            let f = f.clone();
            async move { f.resource_write(p) }
        });
        let f = self.clone();
        s.handle("resourceMkdir", move |_, p| {
            let f = f.clone();
            async move { f.resource_mkdir(p) }
        });
        let f = self.clone();
        s.handle("resourceDelete", move |_, p| {
            let f = f.clone();
            async move { f.resource_delete(p) }
        });
        let f = self.clone();
        s.handle("resourceMove", move |_, p| {
            let f = f.clone();
            async move { f.resource_move(p) }
        });
        let f = self.clone();
        s.handle("resourceCopy", move |_, p| {
            let f = f.clone();
            async move { f.resource_copy(p) }
        });
        let f = self.clone();
        s.handle("createResourceWatch", move |_, p| {
            let f = f.clone();
            async move { f.create_resource_watch(p) }
        });
    }

    /// The writes lock; a panicked writer leaves nothing to protect.
    fn lock_writes(&self) -> std::sync::MutexGuard<'_, ()> {
        self.writes.lock().unwrap_or_else(|e| e.into_inner())
    }
}
