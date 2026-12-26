//! Port of `pkg/chatserver/runtime_pool.go` (docker-agent, read-only) plus
//! the Go `runtimeRunner` interface from `pkg/chatserver/agent.go`.
//!
//! [`RuntimePool`] keeps a small set of runner instances ready for reuse,
//! keyed by agent name. Building a runtime is non-trivial (it resolves the
//! agent's tools, creates per-agent hook executors, sets up channels for
//! resume/elicitation), so reusing the work across requests is a real
//! latency win for hot paths.
//!
//! Concurrency model: a single runtime is *not* safe for concurrent
//! `run_stream` calls (its resume/elicitation channels are per-runtime
//! state). The pool therefore hands a runtime to one caller at a time.
//! Callers Get → use → Put back. When the pool is empty a fresh runtime is
//! built.
//!
//! `max_idle` bounds the number of idle runtimes per agent. Returning a
//! runtime to a full pool is a no-op; it simply gets dropped.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use ruagent_core::{Context, Error, Result};
use ruagent_runtime::runtime::{ElicitationAction, Event, ResumeRequest, Runtime};
use ruagent_runtime::session::SharedSession;
use tokio::sync::mpsc;

use crate::chatserver::conversation_lock::lock_or_recover;

/// Go `chatserver.runtimeRunner` (agent.go): the execution and interaction
/// contract the chat adapter needs.
///
/// Production runners go through the [`RuntimeAdapter`] wrapper around any
/// [`Runtime`], while tests implement this trait directly (Go: the untyped
/// `runtimeRunner` interface plus `*stubRunner` test doubles).
pub trait RuntimeRunner: Send + Sync {
    /// Go `RunStream(ctx, sess) <-chan runtime.Event`.
    fn run_stream(&self, ctx: &Context, sess: SharedSession) -> mpsc::UnboundedReceiver<Event>;
    /// Go `Resume(ctx, req)`.
    fn resume(&self, ctx: &Context, req: ResumeRequest);
    /// Go `ResumeElicitation(ctx, action, content, elicitationID...)`.
    fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: serde_json::Map<String, serde_json::Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()>;
}

/// Adapter forwarding [`RuntimeRunner`] to the frozen [`Runtime`] trait.
///
/// An explicit adapter (rather than a blanket `impl<T: Runtime>
/// RuntimeRunner for T`) so test stubs can implement [`RuntimeRunner`]
/// directly without a coherence conflict — Go achieves the same split with
/// the untyped `runtimeRunner` interface plus `*stubRunner` test doubles.
pub struct RuntimeAdapter<R: Runtime>(pub Arc<R>);

impl<R: Runtime> RuntimeRunner for RuntimeAdapter<R> {
    fn run_stream(&self, ctx: &Context, sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        self.0.run_stream(ctx, sess)
    }
    fn resume(&self, ctx: &Context, req: ResumeRequest) {
        self.0.resume(ctx, req)
    }
    fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: serde_json::Map<String, serde_json::Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()> {
        self.0
            .resume_elicitation(ctx, action, content, elicitation_id)
    }
}

/// Go `errInvalidRuntime`: returned when a caller asks for a runtime for an
/// agent the pool can't create one for. Today this can only happen if
/// runtime construction fails for a reason unrelated to the team (e.g.
/// context cancellation in a future async path), or when the server has no
/// pool at all.
pub fn err_invalid_runtime() -> Error {
    Error::Other(anyhow::anyhow!("failed to acquire runtime"))
}

/// Builds a fresh runner for `agent`. Production closures wire the loaded
/// team into `LocalRuntime::builder` (see [`server`](crate::chatserver::server));
/// tests inject failing or recording factories.
pub type RuntimeFactory = Arc<dyn Fn(&str) -> Result<Arc<dyn RuntimeRunner>> + Send + Sync>;

/// Go `chatserver.runtimePool`.
pub struct RuntimePool {
    factory: RuntimeFactory,
    max_idle: usize,
    mu: Mutex<HashMap<String, IdleQueue>>,
}

/// Go's buffered `chan runtimeRunner` of capacity `maxIdle`, as a
/// mutex-guarded FIFO queue: std has no bounded mpsc channel, and Go's
/// `Put` is non-blocking (`select`/`default` drops when full), so the cap
/// is enforced at enqueue instead. Every operation below takes `mu` and
/// performs no blocking work while holding it, mirroring Go's map-mutex +
/// channel pair.
type IdleQueue = VecDeque<Arc<dyn RuntimeRunner>>;

impl RuntimePool {
    /// Go `newRuntimePool(ctx, team, maxIdle)`. Negative caps are treated
    /// as zero (pooling disabled), matching Go's `if maxIdle < 0` clamp —
    /// the i64 parameter keeps the clamp testable.
    pub fn new(factory: RuntimeFactory, max_idle: i64) -> Self {
        Self {
            factory,
            max_idle: usize::try_from(max_idle).unwrap_or(0),
            mu: Mutex::new(HashMap::new()),
        }
    }

    /// Go `Get`: returns a ready-to-use runtime for the given agent, either
    /// recycled from the pool or freshly created.
    pub fn get(&self, agent: &str) -> Result<Arc<dyn RuntimeRunner>> {
        if let Some(rt) = self.take_idle(agent) {
            return Ok(rt);
        }
        (self.factory)(agent)
    }

    /// Go `Put`: hands a finished runtime back to the pool. If the agent's
    /// idle slot is full the runtime is discarded (not closed: the team owns
    /// the underlying toolsets). The runtime must not be used by the caller
    /// after Put returns. A `None` runner (Go's nil interface) is a no-op.
    ///
    /// Go: `channelFor` creates the map entry *before* the full-pool drop,
    /// so the entry exists even when nothing is queued — mirrored here.
    pub fn put(&self, agent: &str, rt: Option<Arc<dyn RuntimeRunner>>) {
        let Some(rt) = rt else { return };
        if self.max_idle == 0 {
            return;
        }
        let mut pools = lock_or_recover(&self.mu);
        let queue = pools.entry(agent.to_string()).or_default();
        // Pool full: drop on the floor. The team owns the toolsets, so
        // nothing leaks; the runtime itself is ordinary garbage.
        if queue.len() >= self.max_idle {
            return;
        }
        queue.push_back(rt);
    }

    /// Go `takeIdle`: removes and returns an idle runner for `agent`, if
    /// one is queued. Does not allocate a channel for an unknown agent
    /// (Go: `p.idle[agent]` lookup miss returns nil).
    pub fn take_idle(&self, agent: &str) -> Option<Arc<dyn RuntimeRunner>> {
        let mut pools = lock_or_recover(&self.mu);
        pools.get_mut(agent)?.pop_front()
    }

    /// Test seam: whether a per-agent idle channel exists. Go tests assert
    /// `assert.Empty(t, p.idle)` on the unexported map; this is the
    /// descendant-module equivalent.
    #[cfg(test)]
    pub(crate) fn idle_has_channel(&self, agent: &str) -> bool {
        lock_or_recover(&self.mu).contains_key(agent)
    }

    /// Test seam: the effective idle cap after Go's `maxIdle < 0` clamp.
    #[cfg(test)]
    pub(crate) fn max_idle(&self) -> usize {
        self.max_idle
    }

    /// Number of idle runtimes currently queued for `agent` (Go ledger
    /// seam: `len(p.idle[agent])` — the queue length, no channel
    /// allocation for unknown agents).
    pub fn idle_len(&self, agent: &str) -> usize {
        lock_or_recover(&self.mu)
            .get(agent)
            .map_or(0, VecDeque::len)
    }
}
