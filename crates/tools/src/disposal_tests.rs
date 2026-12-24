//! Port of `disposal_test.go`. Go builds composites with `codemode.Wrap`
//! (not ported yet); [`Edges`] (Go `disposalBothEdges`) stands in.

use std::any::{Any, TypeId};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::{Error, Result};
use tokio_util::sync::CancellationToken;

use super::dispose;
use crate::capabilities::{Closer, Runnable, Startable};
use crate::errors::{find, is_canceled};
use crate::startable::{StartableOpts, StartableToolSet};

#[derive(Debug, thiserror::Error)]
#[error("stop failed")]
struct StopFailed;

type ListFn = Box<dyn Fn() -> futures::future::BoxFuture<'static, ()> + Send + Sync>;
type CloseFn = Box<dyn Fn() -> futures::future::BoxFuture<'static, ()> + Send + Sync>;

/// Go `disposalToolSet`.
#[derive(Default)]
struct Raw {
    stops: AtomicUsize,
    closes: AtomicUsize,
    live: Arc<AtomicBool>,
    list: Option<ListFn>,
    gate: Option<(CancellationToken, CancellationToken)>,
    stop_err: bool,
    close: Option<CloseFn>,
}

impl Raw {
    fn gated() -> (Arc<Self>, CancellationToken, CancellationToken) {
        let (s, r) = (CancellationToken::new(), CancellationToken::new());
        (
            Arc::new(Self {
                gate: Some((s.clone(), r.clone())),
                ..Default::default()
            }),
            s,
            r,
        )
    }
}

#[async_trait]
impl ToolSet for Raw {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        if let Some(f) = &self.list {
            f().await;
        }
        Ok(vec![])
    }
    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Startable, dyn Closer)
    }
}
#[async_trait]
impl Startable for Raw {
    async fn start(&self, _: &Context) -> Result<()> {
        if let Some((started, release)) = &self.gate {
            started.cancel();
            release.cancelled().await;
        }
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        self.stops.fetch_add(1, SeqCst);
        self.live.store(false, SeqCst);
        if self.stop_err {
            return Err(anyhow::Error::new(StopFailed).into());
        }
        Ok(())
    }
}
#[async_trait]
impl Closer for Raw {
    async fn close(&self) -> Result<()> {
        self.closes.fetch_add(1, SeqCst);
        if let Some(f) = &self.close {
            f().await;
        }
        Ok(())
    }
}

/// Go `disposalBothEdges`: decorator and composite at once.
struct Edges {
    inner: Option<Arc<dyn ToolSet>>,
    children: Vec<Arc<dyn ToolSet>>,
}
#[async_trait]
impl ToolSet for Edges {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        Ok(vec![])
    }
    fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
        self.inner.clone()
    }
    fn children(&self) -> Vec<Arc<dyn ToolSet>> {
        self.children.clone()
    }
}

fn composite(children: Vec<Arc<dyn ToolSet>>) -> Arc<dyn ToolSet> {
    Arc::new(Edges {
        inner: None,
        children,
    })
}

fn new(ts: Arc<dyn ToolSet>) -> Arc<StartableToolSet> {
    StartableToolSet::new(ts, StartableOpts::default())
}

fn ctx() -> Context {
    Context::background()
}

fn cancelled() -> Context {
    let c = ctx();
    c.cancel.cancel();
    c
}

fn dynv(v: &[&Arc<StartableToolSet>]) -> Vec<Arc<dyn ToolSet>> {
    v.iter().map(|s| (*s).clone() as Arc<dyn ToolSet>).collect()
}

async fn eventually(f: impl Fn() -> bool) {
    for _ in 0..1000 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    panic!("condition not met within 1s");
}

fn is_stop_failed(e: &Error) -> bool {
    find::<StopFailed>(e).is_some()
}

#[tokio::test]
async fn dispose_never_started_shared_composite() {
    let raw = Arc::new(Raw::default());
    let shared = new(raw.clone());
    let comp = new(composite(dynv(&[&shared, &shared])));
    dispose(&ctx(), &dynv(&[&comp, &shared])).await.unwrap();
    dispose(&ctx(), &dynv(&[&comp, &shared])).await.unwrap();
    assert_eq!(raw.stops.load(SeqCst), 1);
    assert_eq!(raw.closes.load(SeqCst), 1);
    assert!(shared.start(&ctx()).await.unwrap_err().to_string().contains("disposed"));
    assert!(comp.start(&ctx()).await.unwrap_err().to_string().contains("disposed"));
}

#[tokio::test]
async fn dispose_after_stop_does_not_stop_twice() {
    let raw = Arc::new(Raw::default());
    let owner = new(raw.clone());
    owner.start(&ctx()).await.unwrap();
    owner.stop(&ctx()).await.unwrap();
    owner.dispose(&ctx()).await.unwrap();
    assert_eq!(raw.stops.load(SeqCst), 1);
    assert_eq!(raw.closes.load(SeqCst), 1);
}

#[tokio::test]
async fn dispose_aggregates_errors_and_closes() {
    let first = Arc::new(Raw {
        stop_err: true,
        ..Default::default()
    });
    let last = Arc::new(Raw::default());
    let e = dispose(&ctx(), &dynv(&[&new(first.clone()), &new(last.clone())]))
        .await
        .unwrap_err();
    assert!(is_stop_failed(&e));
    assert_eq!(first.closes.load(SeqCst), 1);
    assert_eq!(last.closes.load(SeqCst), 1);
}

#[tokio::test]
async fn dispose_waits_for_every_shared_owner() {
    let (raw, started_tok, release) = Raw::gated();
    let (idle, running) = (new(raw.clone()), new(raw.clone()));
    let r = running.clone();
    let started = tokio::spawn(async move { r.start(&ctx()).await });
    started_tok.cancelled().await;
    let e = dispose(&cancelled(), &dynv(&[&idle, &running])).await.unwrap_err();
    assert!(is_canceled(&e));
    assert_eq!(raw.stops.load(SeqCst), 0);
    assert_eq!(raw.closes.load(SeqCst), 0);
    release.cancel();
    started.await.unwrap().unwrap();
    eventually(|| raw.closes.load(SeqCst) == 1).await;
    dispose(&ctx(), &dynv(&[&idle, &running])).await.unwrap();
    assert_eq!(raw.stops.load(SeqCst), 1);
    assert_eq!(raw.closes.load(SeqCst), 1);
}

#[tokio::test]
async fn dispose_stops_restarted_inner_owner() {
    let raw = Arc::new(Raw::default());
    let inner = new(raw.clone());
    let outer = new(inner.clone());
    outer.start(&ctx()).await.unwrap();
    outer.stop(&ctx()).await.unwrap();
    inner.start(&ctx()).await.unwrap();
    dispose(&ctx(), &dynv(&[&outer, &inner])).await.unwrap();
    assert_eq!(raw.stops.load(SeqCst), 2);
    assert_eq!(raw.closes.load(SeqCst), 1);
}

#[tokio::test]
async fn dispose_cleans_independent_roots_while_start_is_stuck() {
    let (wedged, started_tok, release) = Raw::gated();
    let (idle, running) = (new(wedged.clone()), new(wedged.clone()));
    let r = running.clone();
    let started = tokio::spawn(async move { r.start(&ctx()).await });
    started_tok.cancelled().await;
    let independent = Arc::new(Raw::default());
    let owner = new(independent.clone());
    let e = dispose(&cancelled(), &dynv(&[&idle, &running, &owner])).await.unwrap_err();
    assert!(is_canceled(&e));
    assert_eq!(independent.stops.load(SeqCst), 1);
    assert_eq!(independent.closes.load(SeqCst), 1);
    assert_eq!(wedged.closes.load(SeqCst), 0);
    assert!(idle.start(&ctx()).await.unwrap_err().to_string().contains("disposed"));
    release.cancel();
    started.await.unwrap().unwrap();
    eventually(|| wedged.closes.load(SeqCst) == 1).await;
    dispose(&ctx(), &dynv(&[&running, &idle, &owner])).await.unwrap();
    assert_eq!(wedged.stops.load(SeqCst), 1);
    assert_eq!(wedged.closes.load(SeqCst), 1);
    assert_eq!(independent.closes.load(SeqCst), 1);
}

#[tokio::test]
async fn dispose_waits_for_late_listing_and_rejects_new_listings() {
    for stopped in [false, true] {
        let (entered, resume) = (CancellationToken::new(), CancellationToken::new());
        let listings = Arc::new(AtomicUsize::new(0));
        let live = Arc::new(AtomicBool::new(false));
        let (e2, r2, l2, lv) = (entered.clone(), resume.clone(), listings.clone(), live.clone());
        let raw = Arc::new(Raw {
            live: live.clone(),
            list: Some(Box::new(move || {
                let (e2, r2, l2, lv) = (e2.clone(), r2.clone(), l2.clone(), lv.clone());
                Box::pin(async move {
                    if l2.fetch_add(1, SeqCst) == 0 {
                        e2.cancel();
                        r2.cancelled().await;
                    }
                    lv.store(true, SeqCst);
                })
            })),
            ..Default::default()
        });
        let owner = new(raw.clone());
        if stopped {
            owner.start(&ctx()).await.unwrap();
            owner.stop(&ctx()).await.unwrap();
        }
        let previous = raw.stops.load(SeqCst);
        let o = owner.clone();
        let listed = tokio::spawn(async move { o.tools(&ctx()).await.map(|_| ()) });
        entered.cancelled().await;
        let independent = Arc::new(Raw::default());
        let e = dispose(&cancelled(), &dynv(&[&owner, &new(independent.clone())]))
            .await
            .unwrap_err();
        assert!(is_canceled(&e), "stopped={stopped}");
        assert_eq!(raw.closes.load(SeqCst), 0, "listing may still create a resource");
        assert_eq!(raw.stops.load(SeqCst), previous);
        assert_eq!(independent.closes.load(SeqCst), 1);
        assert!(owner.tools(&ctx()).await.unwrap_err().to_string().contains("disposed"));
        assert_eq!(listings.load(SeqCst), 1);
        resume.cancel();
        listed.await.unwrap().unwrap();
        eventually(|| raw.closes.load(SeqCst) == 1).await;
        owner.dispose(&ctx()).await.unwrap();
        assert_eq!(raw.stops.load(SeqCst), previous + 1, "stopped={stopped}");
        assert!(!live.load(SeqCst), "late listing startup must be stopped");
    }
}

#[tokio::test]
async fn dispose_joins_overlapping_roots_transitively() {
    let (shared, started_tok, release) = Raw::gated();
    let (idle, running) = (new(shared.clone()), new(shared.clone()));
    let other = Arc::new(Raw::default());
    let other_owner = new(other.clone());
    let bridge = new(composite(dynv(&[&idle, &other_owner])));
    let r = running.clone();
    let started = tokio::spawn(async move { r.start(&ctx()).await });
    started_tok.cancelled().await;
    let e = dispose(&cancelled(), &dynv(&[&running, &other_owner, &bridge])).await.unwrap_err();
    assert!(is_canceled(&e));
    assert_eq!(shared.closes.load(SeqCst), 0);
    assert_eq!(other.closes.load(SeqCst), 0, "bridge owns both resources and must drain first");
    release.cancel();
    started.await.unwrap().unwrap();
    eventually(|| shared.closes.load(SeqCst) == 1 && other.closes.load(SeqCst) == 1).await;
    dispose(&ctx(), &dynv(&[&running, &other_owner, &bridge])).await.unwrap();
    assert_eq!(shared.stops.load(SeqCst), 1);
    assert_eq!(other.stops.load(SeqCst), 1);
}

#[tokio::test]
async fn dispose_drains_every_outstanding_listing() {
    let resume = [CancellationToken::new(), CancellationToken::new()];
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<usize>();
    let listings = Arc::new(AtomicUsize::new(0));
    let (res, l) = (resume.clone(), listings.clone());
    let raw = Arc::new(Raw {
        list: Some(Box::new(move || {
            let i = l.fetch_add(1, SeqCst);
            let (tx, r) = (tx.clone(), res[i].clone());
            Box::pin(async move {
                tx.send(i).unwrap();
                r.cancelled().await;
            })
        })),
        ..Default::default()
    });
    let owner = new(raw.clone());
    let (tx_done, mut listed) = tokio::sync::mpsc::unbounded_channel();
    for _ in 0..2 {
        let (o, t) = (owner.clone(), tx_done.clone());
        tokio::spawn(async move { t.send(o.tools(&ctx()).await.map(|_| ())).unwrap() });
    }
    rx.recv().await;
    rx.recv().await;
    let o = owner.clone();
    let disposed = tokio::spawn(async move { o.dispose(&ctx()).await });
    for _ in 0..1000 {
        if !owner.try_is_available().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    resume[0].cancel();
    listed.recv().await.unwrap().unwrap();
    assert_eq!(raw.closes.load(SeqCst), 0, "the second listing must also drain");
    resume[1].cancel();
    listed.recv().await.unwrap().unwrap();
    disposed.await.unwrap().unwrap();
    assert_eq!(raw.stops.load(SeqCst), 1);
    assert_eq!(raw.closes.load(SeqCst), 1);
}

#[tokio::test]
async fn dispose_stops_shared_leaf_regardless_of_owner_order() {
    for reverse in [false, true] {
        let raw = Arc::new(Raw::default());
        let (stopped, running) = (new(raw.clone()), new(raw.clone()));
        stopped.start(&ctx()).await.unwrap();
        stopped.stop(&ctx()).await.unwrap();
        running.start(&ctx()).await.unwrap();
        raw.live.store(true, SeqCst);
        let mut owners = dynv(&[&stopped, &running]);
        if reverse {
            owners.reverse();
        }
        dispose(&ctx(), &owners).await.unwrap();
        assert_eq!(raw.stops.load(SeqCst), 2, "reverse={reverse}");
        assert!(!raw.live.load(SeqCst));
        assert_eq!(raw.closes.load(SeqCst), 1);
        dispose(&ctx(), &owners).await.unwrap();
        assert_eq!(raw.stops.load(SeqCst), 2);
        assert_eq!(raw.closes.load(SeqCst), 1);
    }
}

#[tokio::test]
async fn dispose_traverses_both_edge_types() {
    let (decorated, child) = (Arc::new(Raw::default()), Arc::new(Raw::default()));
    let shared = new(decorated.clone());
    let root: Arc<dyn ToolSet> = Arc::new(Edges {
        inner: Some(shared.clone()),
        children: dynv(&[&shared, &new(child.clone())]),
    });
    dispose(&ctx(), &[root]).await.unwrap();
    for raw in [decorated, child] {
        assert_eq!(raw.stops.load(SeqCst), 1);
        assert_eq!(raw.closes.load(SeqCst), 1);
    }
}

/// Go `disposalRunnable`.
#[derive(Default)]
struct Worker {
    active: AtomicBool,
    closed_while_active: AtomicBool,
    closes: AtomicUsize,
    started: CancellationToken,
    exited: Option<CancellationToken>,
    wait_for: Option<(CancellationToken, CancellationToken)>,
}
#[async_trait]
impl ToolSet for Worker {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        Ok(vec![])
    }
    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Runnable, dyn Closer)
    }
}
#[async_trait]
impl Runnable for Worker {
    async fn run(&self, ctx: Context) {
        self.active.store(true, SeqCst);
        self.started.cancel();
        ctx.cancelled().await;
        if let Some(e) = &self.exited {
            e.cancel();
        }
        if let Some((wait_for, unblock)) = &self.wait_for {
            tokio::select! { _ = wait_for.cancelled() => {}, _ = unblock.cancelled() => {} }
        }
        self.active.store(false, SeqCst);
    }
}
#[async_trait]
impl Closer for Worker {
    async fn close(&self) -> Result<()> {
        self.closed_while_active
            .store(self.active.load(SeqCst), SeqCst);
        self.closes.fetch_add(1, SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn dispose_joins_shared_runnable_before_close() {
    for reverse in [false, true] {
        let raw = Arc::new(Worker::default());
        let (idle, running) = (new(raw.clone()), new(raw.clone()));
        running.start(&ctx()).await.unwrap();
        raw.started.cancelled().await;
        let mut owners = dynv(&[&idle, &running]);
        if reverse {
            owners.reverse();
        }
        dispose(&ctx(), &owners).await.unwrap();
        assert!(!raw.closed_while_active.load(SeqCst), "runs must be joined before close");
        assert!(!raw.active.load(SeqCst));
        assert_eq!(raw.closes.load(SeqCst), 1);
        running.stop(&ctx()).await.unwrap();
    }
}

#[tokio::test]
async fn dispose_overlapping_calls() {
    for reverse in [false, true] {
        let (entered, resume) = (CancellationToken::new(), CancellationToken::new());
        let closes = Arc::new(AtomicUsize::new(0));
        let (e2, r2, c2) = (entered.clone(), resume.clone(), closes.clone());
        let raw = Arc::new(Raw {
            close: Some(Box::new(move || {
                let (e2, r2, c2) = (e2.clone(), r2.clone(), c2.clone());
                Box::pin(async move {
                    if c2.fetch_add(1, SeqCst) == 0 {
                        e2.cancel();
                        r2.cancelled().await;
                    }
                })
            })),
            ..Default::default()
        });
        let (first, second) = (new(raw.clone()), new(raw.clone()));
        let f = first.clone();
        let done = tokio::spawn(async move { f.dispose(&ctx()).await });
        entered.cancelled().await;
        let mut owners = dynv(&[&first, &second]);
        if reverse {
            owners.reverse();
        }
        let o2 = owners.clone();
        let overlapped = tokio::spawn(async move { dispose(&ctx(), &o2).await });
        for _ in 0..1000 {
            if !second.try_is_available().await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        resume.cancel();
        done.await.unwrap().unwrap();
        overlapped.await.unwrap().unwrap();
        dispose(&ctx(), &owners).await.unwrap();
        assert_eq!(raw.stops.load(SeqCst), 1, "reverse={reverse}");
        assert_eq!(raw.closes.load(SeqCst), 1);
        assert!(second.start(&ctx()).await.unwrap_err().to_string().contains("disposed"));
    }
}

#[tokio::test]
async fn dispose_cancels_all_runnables_before_joining() {
    let (peer_exited, unblock) = (CancellationToken::new(), CancellationToken::new());
    let first = Arc::new(Worker {
        wait_for: Some((peer_exited.clone(), unblock.clone())),
        ..Default::default()
    });
    let peer = Arc::new(Worker {
        exited: Some(peer_exited),
        ..Default::default()
    });
    let owners = [new(first.clone()), new(peer.clone())];
    for (o, raw) in owners.iter().zip([&first, &peer]) {
        o.start(&ctx()).await.unwrap();
        raw.started.cancelled().await;
    }
    let root = composite(dynv(&[&owners[0], &owners[1]]));
    let res = tokio::time::timeout(Duration::from_secs(1), dispose(&ctx(), &[root])).await;
    if res.is_err() {
        unblock.cancel();
        panic!("disposal joined a worker before cancelling its peer");
    }
    res.unwrap().unwrap();
    assert_eq!(first.closes.load(SeqCst), 1);
    assert_eq!(peer.closes.load(SeqCst), 1);
}

#[tokio::test]
async fn dispose_overlapping_calls_preserve_nested_errors() {
    let raw = Arc::new(Raw {
        stop_err: true,
        ..Default::default()
    });
    let inner = new(raw.clone());
    let shared: Arc<dyn ToolSet> = Arc::new(Edges {
        inner: Some(inner),
        children: vec![],
    });
    let (first, second) = (new(shared.clone()), new(shared));
    assert!(is_stop_failed(&first.dispose(&ctx()).await.unwrap_err()));
    assert!(is_stop_failed(&dispose(&ctx(), &dynv(&[&first, &second])).await.unwrap_err()));
    assert!(is_stop_failed(&second.dispose(&ctx()).await.unwrap_err()));
    assert_eq!(raw.stops.load(SeqCst), 1);
    assert_eq!(raw.closes.load(SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dispose_concurrent_calls_share_canonical_owner() {
    let raw = Arc::new(Raw::default());
    let shared = new(raw.clone());
    let (first, second) = (new(shared.clone()), new(shared));
    let (f, s) = (first.clone(), second.clone());
    let a = tokio::spawn(async move { f.dispose(&ctx()).await });
    let b = tokio::spawn(async move { s.dispose(&ctx()).await });
    a.await.unwrap().unwrap();
    b.await.unwrap().unwrap();
    first.dispose(&ctx()).await.unwrap();
    second.dispose(&ctx()).await.unwrap();
    assert_eq!(raw.stops.load(SeqCst), 1);
    assert_eq!(raw.closes.load(SeqCst), 1);
}

#[tokio::test]
async fn dispose_shared_owners_retain_errors() {
    for reverse in [false, true] {
        let raw = Arc::new(Raw {
            stop_err: true,
            ..Default::default()
        });
        let shared: Arc<dyn ToolSet> = Arc::new(Edges {
            inner: Some(new(raw.clone())),
            children: vec![],
        });
        let (first, second) = (new(shared.clone()), new(shared));
        let mut owners = dynv(&[&first, &second]);
        if reverse {
            owners.reverse();
        }
        assert!(is_stop_failed(&dispose(&ctx(), &owners).await.unwrap_err()));
        assert!(is_stop_failed(&first.dispose(&ctx()).await.unwrap_err()));
        assert!(is_stop_failed(&second.dispose(&ctx()).await.unwrap_err()));
        assert_eq!(raw.stops.load(SeqCst), 1);
        assert_eq!(raw.closes.load(SeqCst), 1);
    }
}

#[tokio::test]
async fn dispose_of_nothing_is_ok() {
    dispose(&ctx(), &[]).await.unwrap();
    let _unused: Mutex<()> = Mutex::new(());
}
