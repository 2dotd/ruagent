//! Port of `strategy/watch.go`: debounced file watching shared by the BM25
//! and vector strategies. fsnotify's `Events`/`Errors` channels become two
//! tokio receivers fed by [`NotifyWatcher`] (or by tests directly).

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::anyhow;
use async_trait::async_trait;
use ruagent_core::Context;
use ruagent_support::fsx;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::ShouldIgnoreFn;
use crate::errors::{ctx_err, Result};

pub const FILE_WATCH_DEBOUNCE: Duration = Duration::from_secs(2);

/// Go `WithWatchDebounce`: context value overriding the debounce in tests.
#[derive(Debug, Clone, Copy)]
pub struct WatchDebounce(pub Duration);

pub fn with_watch_debounce(ctx: &Context, d: Duration) -> Context {
    ctx.with_value(WatchDebounce(d))
}

fn watch_debounce(ctx: &Context) -> Duration {
    match ctx.value::<WatchDebounce>() {
        Some(WatchDebounce(d)) if !d.is_zero() => *d,
        _ => FILE_WATCH_DEBOUNCE,
    }
}

/// fsnotify `Op` bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Op(pub u8);

impl Op {
    pub const CREATE: Op = Op(1);
    pub const WRITE: Op = Op(2);
    pub const REMOVE: Op = Op(4);
    pub const RENAME: Op = Op(8);
    pub const CHMOD: Op = Op(16);

    pub fn has(self, other: Op) -> bool {
        self.0 & other.0 != 0
    }
}

#[derive(Debug, Clone)]
pub struct WatchEvent {
    pub name: String,
    pub op: Op,
}

impl WatchEvent {
    pub fn new(name: impl Into<String>, op: Op) -> Self {
        Self { name: name.into(), op }
    }
}

#[derive(Debug, Clone)]
pub enum WatchError {
    /// fsnotify `ErrEventOverflow`: events were lost, rescan everything.
    Overflow,
    Other(String),
}

/// Callbacks of `watchFileChanges` (`addPath`, `process`, `rescan`, `closeWatcher`).
#[async_trait]
pub trait WatchHooks: Send + Sync {
    async fn add_path(&self, ctx: &Context, path: &str) -> Result<()>;
    async fn process(&self, ctx: &Context, files: Vec<String>);
    async fn rescan(&self, ctx: &Context) -> Result<()>;
    fn close_watcher(&self) -> Result<()>;
}

#[derive(Default)]
struct Batch {
    files: Vec<String>,
    created: Vec<String>,
    rescan: bool,
    initial: bool,
}

/// Keeps draining events while registration or indexing blocks; a single
/// worker owns batches. Events are drained during cancellation too, since
/// some backends need delivery to finish an `add` before they can close.
pub async fn watch_file_changes(
    ctx: &Context,
    events: &mut mpsc::Receiver<WatchEvent>,
    errors: &mut mpsc::Receiver<WatchError>,
    name: &str,
    doc_paths: &[String],
    ignore: Option<&ShouldIgnoreFn>,
    hooks: &dyn WatchHooks,
) -> Result<()> {
    let child = ctx.child();
    let (jobs_tx, mut jobs_rx) = mpsc::channel::<Batch>(1);
    let (done_tx, mut done_rx) = mpsc::channel::<()>(1);

    let worker = async {
        loop {
            let batch = tokio::select! {
                _ = child.cancelled() => return,
                b = jobs_rx.recv() => match b { Some(b) => b, None => return },
            };
            let mut rescan = batch.rescan;
            for path in &batch.created {
                if child.is_cancelled() {
                    return;
                }
                if let Err(e) = hooks.add_path(&child, path).await {
                    if !child.is_cancelled() {
                        tracing::warn!(strategy = name, path, error = %e, "Failed to watch path");
                    }
                }
                if !batch.initial && std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
                    rescan = true;
                }
            }
            if child.is_cancelled() {
                return;
            }
            if rescan {
                if let Err(e) = hooks.rescan(&child).await {
                    if !child.is_cancelled() {
                        tracing::error!(strategy = name, error = %e, "Failed to reconcile watched files");
                    }
                }
            } else if !batch.files.is_empty() {
                hooks.process(&child, batch.files).await;
            }
            if done_tx.send(()).await.is_err() {
                return;
            }
        }
    };
    tokio::pin!(worker);
    let mut worker_done = false;

    let result = {
        let main = async {
            let _ = jobs_tx.try_send(Batch {
                created: doc_paths.to_vec(),
                initial: true,
                ..Default::default()
            });
            let mut busy = true;
            let mut deadline: Option<Instant> = None;
            let mut due = false;
            let mut pending = BTreeSet::new();
            let mut created = BTreeSet::new();
            let mut needs_rescan = false;
            let delay = watch_debounce(ctx);
            loop {
                ctx_err(ctx)?;
                if due && !busy {
                    let _ = jobs_tx.try_send(Batch {
                        files: std::mem::take(&mut pending).into_iter().collect(),
                        created: std::mem::take(&mut created).into_iter().collect(),
                        rescan: needs_rescan,
                        initial: false,
                    });
                    needs_rescan = false;
                    due = false;
                    busy = true;
                }
                tokio::select! {
                    _ = ctx.cancelled() => return ctx_err(ctx),
                    Some(()) = done_rx.recv() => busy = false,
                    _ = tokio::time::sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                        deadline = None;
                        due = true;
                    }
                    ev = events.recv() => {
                        let Some(ev) = ev else {
                            return Err(anyhow!("file watcher events closed unexpectedly"));
                        };
                        let relevant = Op(Op::WRITE.0 | Op::CREATE.0 | Op::REMOVE.0 | Op::RENAME.0);
                        if !ev.op.has(relevant) {
                            continue;
                        }
                        if ev.op.has(Op::CREATE) {
                            created.insert(ev.name.clone());
                            if deadline.is_none() && !due {
                                due = false;
                                deadline = Some(Instant::now() + delay);
                            }
                        }
                        let matches = fsx::matches(&ev.name, doc_paths).unwrap_or(false);
                        if !matches || ignore.is_some_and(|f| f(&ev.name)) {
                            continue;
                        }
                        pending.insert(ev.name);
                        due = false;
                        deadline = Some(Instant::now() + delay);
                    }
                    er = errors.recv() => {
                        match er {
                            None => return Err(anyhow!("file watcher errors closed unexpectedly")),
                            Some(WatchError::Overflow) => {
                                created.extend(doc_paths.iter().cloned());
                                needs_rescan = true;
                                due = false;
                                deadline = Some(Instant::now() + delay);
                            }
                            Some(WatchError::Other(e)) => {
                                tracing::error!(strategy = name, error = %e, "File watcher error");
                            }
                        }
                    }
                }
            }
        };
        tokio::pin!(main);
        loop {
            tokio::select! {
                r = &mut main => break r,
                _ = &mut worker, if !worker_done => worker_done = true,
            }
        }
    };

    child.cancel.cancel();
    let (mut ev_open, mut er_open) = (true, true);
    while !worker_done {
        tokio::select! {
            _ = &mut worker => worker_done = true,
            e = events.recv(), if ev_open => ev_open = e.is_some(),
            e = errors.recv(), if er_open => er_open = e.is_some(),
        }
    }
    let _ = hooks.close_watcher();
    result
}

/// Adapter from the `notify` crate to the fsnotify-style channels.
/// Directories are watched non-recursively, like fsnotify.
pub struct NotifyWatcher {
    watcher: Mutex<Option<notify::RecommendedWatcher>>,
}

impl NotifyWatcher {
    /// Go `fsnotify.NewBufferedWatcher(1024)`.
    pub fn new() -> Result<(Arc<Self>, mpsc::Receiver<WatchEvent>, mpsc::Receiver<WatchError>)> {
        use notify::event::{EventKind, ModifyKind};
        let (ev_tx, ev_rx) = mpsc::channel(1024);
        let (er_tx, er_rx) = mpsc::channel(1);
        let handler = move |res: notify::Result<notify::Event>| match res {
            Ok(event) => {
                if event.need_rescan() {
                    let _ = er_tx.try_send(WatchError::Overflow);
                    return;
                }
                let op = match event.kind {
                    EventKind::Create(_) => Op::CREATE,
                    EventKind::Modify(ModifyKind::Name(_)) => Op::RENAME,
                    EventKind::Modify(ModifyKind::Metadata(_)) => Op::CHMOD,
                    EventKind::Modify(_) => Op::WRITE,
                    EventKind::Remove(_) => Op::REMOVE,
                    _ => return,
                };
                for p in event.paths {
                    let ev = WatchEvent::new(p.to_string_lossy(), op);
                    if ev_tx.try_send(ev).is_err() {
                        let _ = er_tx.try_send(WatchError::Overflow);
                    }
                }
            }
            Err(e) => {
                let _ = er_tx.try_send(WatchError::Other(e.to_string()));
            }
        };
        let w = notify::recommended_watcher(handler)
            .map_err(|e| crate::wrapf!(e, "failed to create file watcher"))?;
        Ok((
            Arc::new(Self {
                watcher: Mutex::new(Some(w)),
            }),
            ev_rx,
            er_rx,
        ))
    }

    pub fn add(&self, path: &str) -> Result<()> {
        use notify::Watcher;
        let mut g = self.watcher.lock().unwrap_or_else(|e| e.into_inner());
        let w = g.as_mut().ok_or_else(|| anyhow!("watcher closed"))?;
        w.watch(std::path::Path::new(path), notify::RecursiveMode::NonRecursive)?;
        Ok(())
    }

    pub fn close(&self) {
        self.watcher.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

#[cfg(test)]
mod tests;
