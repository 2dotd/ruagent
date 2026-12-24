//! Port of `pkg/tools/disposal.go`: final, one-shot release of a toolset
//! graph (unlike Stop, which permits a later Start). Go compares toolset
//! interface values; here nodes are identified by allocation address.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use futures::future::BoxFuture;
use ruagent_core::context::Context;
use ruagent_core::tools::{as_cap, ToolSet};
use ruagent_core::{Error, Result};

use crate::capabilities::{Closer, Startable};
use crate::errors::{shared, Joined};
use crate::graph::walk;
use crate::startable::StartableToolSet;

fn key(ts: &Arc<dyn ToolSet>) -> usize {
    Arc::as_ptr(ts) as *const () as usize
}

/// `errors.Join` returning a `Result`.
fn join_errors(mut errs: Vec<Error>) -> Result<()> {
    match errs.len() {
        0 => Ok(()),
        1 => Err(errs.pop().unwrap()),
        _ => Err(Error::Other(anyhow::Error::new(Joined(errs)))),
    }
}

/// Go `Dispose`: pass every owner of shared resources together. Shared
/// children are disposed once; composites' children own the leaf cleanup;
/// [`Closer`] toolsets are closed.
pub async fn dispose(ctx: &Context, toolsets: &[Arc<dyn ToolSet>]) -> Result<()> {
    let mut errs = Vec::new();
    for group in disposal_groups(toolsets) {
        if let Err(e) = dispose_group(ctx.clone(), group).await {
            errs.push(e);
        }
    }
    join_errors(errs)
}

#[derive(Clone)]
struct Group {
    roots: Vec<Arc<dyn ToolSet>>,
    nodes: HashSet<usize>,
}

// Only roots sharing nodes must wait for each other's lifecycle operations.
fn disposal_groups(toolsets: &[Arc<dyn ToolSet>]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for root in toolsets {
        let mut group = Group {
            roots: vec![root.clone()],
            nodes: HashSet::new(),
        };
        walk(root, &mut |ts| group.nodes.insert(key(ts)));
        for i in (0..groups.len()).rev() {
            if !groups[i].nodes.is_disjoint(&group.nodes) {
                let existing = groups.remove(i);
                let mut roots = existing.roots;
                roots.append(&mut group.roots);
                group.roots = roots;
                group.nodes.extend(existing.nodes);
            }
        }
        groups.push(group);
    }
    groups
}

fn dispose_group(ctx: Context, group: Group) -> BoxFuture<'static, Result<()>> {
    Box::pin(async move {
        let mut owners: Vec<Arc<StartableToolSet>> = Vec::new();
        let mut seen = HashSet::new();
        for root in &group.roots {
            walk(root, &mut |ts| {
                if !seen.insert(key(ts)) {
                    return false;
                }
                if let Some(o) = as_cap::<StartableToolSet>(ts) {
                    owners.push(o);
                }
                true
            });
        }
        // Close admission before waiting: Tools may lazily create resources too.
        let pending: Vec<_> = owners.iter().filter_map(|o| o.begin_disposal()).collect();
        for done in pending {
            if done.is_cancelled() {
                continue;
            }
            tokio::select! {
                _ = done.cancelled() => {}
                _ = ctx.cancelled() => {
                    defer_disposal(&ctx, group);
                    return Err(Error::Cancelled);
                }
            }
        }
        // Shared leaves must not be closed while any of their owners is starting.
        if let Err(e) = lock_disposal_owners(&ctx, &owners).await {
            defer_disposal(&ctx, group);
            return Err(e);
        }

        // Cancel every worker before joining: shutdown may depend on a peer exiting.
        for o in &owners {
            if let Some(run) = &o.st().run {
                run.cancel();
            }
        }
        let mut d = Disposal::default();
        for o in &owners {
            let run = o.st().run.take();
            if let Some(run) = run {
                run.stop().await;
            }
            if o.st().disposed {
                walk(o.inner(), &mut |ts| {
                    d.cleaned.insert(key(ts));
                    true
                });
            }
        }
        for ts in &group.roots {
            d.collect_stops(ts, false);
        }
        let mut errs = Vec::new();
        for ts in &group.roots {
            if let Err(e) = d.dispose(&ctx, ts.clone(), false).await {
                errs.push(e);
            }
        }
        for o in owners.iter().rev() {
            o.unlock().await;
        }
        join_errors(errs)
    })
}

fn defer_disposal(ctx: &Context, group: Group) {
    let ctx = ctx.without_cancel();
    tokio::spawn(async move {
        if let Err(e) = dispose_group(ctx, group).await {
            tracing::warn!(error = %e, "Failed to dispose toolsets after pending operation");
        }
    });
}

// Release earlier locks before waiting: Start can hold an outer owner while
// waiting for an inner one, and concurrent disposals may visit different roots.
async fn lock_disposal_owners(ctx: &Context, owners: &[Arc<StartableToolSet>]) -> Result<()> {
    loop {
        let mut locked = 0;
        while locked < owners.len() && owners[locked].mu.try_lock() {
            locked += 1;
        }
        if locked == owners.len() {
            return Ok(());
        }
        // A pending parent Stop may acquire a child lock: defer that
        // handshake until disposal owns (and has released) the whole graph.
        for o in &owners[..locked] {
            o.release_raw();
        }
        if !owners[locked].mu.lock_context(ctx).await {
            return Err(Error::Cancelled);
        }
        owners[locked].unlock().await;
    }
}

#[derive(Default)]
struct Disposal {
    seen: HashSet<usize>,
    cleaned: HashSet<usize>,
    running: HashSet<usize>,
    stopped: HashSet<usize>,
    results: HashMap<usize, Arc<Error>>,
}

impl Disposal {
    // Aggregate every owner's requirement before cleanup deduplicates shared leaves.
    fn collect_stops(&mut self, ts: &Arc<dyn ToolSet>, mut stopped: bool) {
        if let Some(o) = as_cap::<StartableToolSet>(ts) {
            let st = o.st();
            if st.disposed {
                return;
            }
            stopped = st.stopped;
        }
        let set = if stopped {
            &mut self.stopped
        } else {
            &mut self.running
        };
        if !set.insert(key(ts)) {
            return;
        }
        if let Some(inner) = ts.unwrap_toolset() {
            self.collect_stops(&inner, stopped);
        }
        for child in ts.children() {
            self.collect_stops(&child, stopped);
        }
    }

    fn dispose<'a>(
        &'a mut self,
        ctx: &'a Context,
        ts: Arc<dyn ToolSet>,
        stopped: bool,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let k = key(&ts);
            if !self.seen.insert(k) {
                return self.results.get(&k).map_or(Ok(()), |e| Err(shared(e)));
            }
            let res = self.dispose_node(ctx, ts, stopped).await;
            match res {
                Ok(()) => Ok(()),
                Err(e) => {
                    let e = Arc::new(e);
                    self.results.insert(k, e.clone());
                    Err(shared(&e))
                }
            }
        })
    }

    async fn dispose_node(
        &mut self,
        ctx: &Context,
        ts: Arc<dyn ToolSet>,
        stopped: bool,
    ) -> Result<()> {
        if let Some(o) = as_cap::<StartableToolSet>(&ts) {
            let (stop_err, owner_stopped) = {
                let mut st = o.st();
                if st.disposed {
                    return st.dispose_err.as_ref().map_or(Ok(()), |e| Err(shared(e)));
                }
                st.disposed = true;
                (st.stop_err.clone(), st.stopped)
            };
            let mut errs: Vec<Error> = stop_err.iter().map(shared).collect();
            if let Err(e) = self.dispose(ctx, o.inner().clone(), owner_stopped).await {
                errs.push(e);
            }
            let res = join_errors(errs);
            let mut st = o.st();
            st.started = false;
            return match res {
                Ok(()) => Ok(()),
                Err(e) => {
                    let e = Arc::new(e);
                    st.dispose_err = Some(e.clone());
                    Err(shared(&e))
                }
            };
        }

        let mut errs = Vec::new();
        let inner = ts.unwrap_toolset();
        let children = ts.children();
        let leaf = inner.is_none() && children.is_empty();
        if let Some(inner) = inner {
            if let Err(e) = self.dispose(ctx, inner, stopped).await {
                errs.push(e);
            }
        }
        for child in children {
            if let Err(e) = self.dispose(ctx, child, stopped).await {
                errs.push(e);
            }
        }
        // Still traverse cleaned decorators so nested owners retain their errors.
        if self.cleaned.contains(&key(&ts)) {
            return join_errors(errs);
        }
        if leaf && self.running.contains(&key(&ts)) {
            if let Some(s) = as_cap::<dyn Startable>(&ts) {
                if let Err(e) = s.stop(ctx).await {
                    errs.push(e);
                }
            }
        }
        if let Some(c) = as_cap::<dyn Closer>(&ts) {
            if let Err(e) = c.close().await {
                errs.push(e);
            }
        }
        join_errors(errs)
    }
}

#[cfg(test)]
#[path = "disposal_tests.rs"]
mod tests;
