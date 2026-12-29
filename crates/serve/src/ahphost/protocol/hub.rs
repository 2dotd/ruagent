//! Port of `pkg/ahphost/protocol/hub.go`: the hub owns the authoritative
//! state of every channel. Each change goes through the channel's reducer,
//! gets the next serverSeq, and is sent to subscribers while the lock is
//! held, so every peer sees one order.
//!
//! Seams (ledger in `docs/port/serve-ahphost.md`):
//! - **S-1 reducer seam**: Go reduces root state with `ahp.ApplyActionToRoot`
//!   from the unported `ahp` client SDK. [`RootReducer`] is injectable; the
//!   default applies nothing (`NoOp`) until the reducers slice lands.
//! - Peer identity is pointer identity of [`Conn`](super::conn::Conn)
//!   (Go's `map[peer]struct{}`), via [`PeerKey`](super::conn::PeerKey).
//! - **D-6**: Go's `Snapshot`/`Tx.Root` alias live state (pointers); the
//!   port clones, because Rust channels own their state behind the hub's
//!   lock. Clones are still encoded under the lock, as in Go.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
};

use serde_json::Value;

use super::conn::PeerKey;
use super::jsonrpc::notification_frame;
use super::server::Rule;
use crate::ahphost::types::{
    ActionEnvelope, ActionOrigin, RootState, Snapshot, SnapshotState, StateAction, URI,
    ROOT_RESOURCE_URI,
};

/// Go `replayCapacity` / `replayBytes`: bound the actions kept for
/// reconnect; older gaps get snapshots.
const REPLAY_CAPACITY: usize = 4096;
const REPLAY_BYTES: usize = 64 << 20;

/// Port of `ahp.ReduceOutcome` (reducers.go): what happened when a reducer
/// was asked to apply an action. Go's iota makes `Applied` the zero value;
/// the engine only compares against `Applied`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ReduceOutcome {
    /// Go `ReduceOutcomeApplied`: the action was applied and the state
    /// changed (or the reducer chose to report a change).
    #[default]
    Applied,
    /// Go `ReduceOutcomeNoOp`: recognized but had no effect.
    NoOp,
    /// Go `ReduceOutcomeOutOfScope`: the action targets a different state.
    OutOfScope,
}

/// Go `ErrChannelExists` / `ErrChannelNotFound`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HubError {
    #[error("channel already exists")]
    ChannelExists,
    #[error("channel not found")]
    ChannelNotFound,
}

/// Outcome of a client action dispatch (Go `dispatchClient`'s error pair).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientDispatchError {
    /// Go `ErrChannelNotFound`: no echo, no log.
    ChannelNotFound,
    /// The rule refused the action; it is echoed with this reason.
    Rejected(String),
}

/// Seam S-1: the root-state reducer. Go: `ahp.ApplyActionToRoot`.
pub type RootReducer = Arc<dyn Fn(&mut RootState, &StateAction) -> ReduceOutcome + Send + Sync>;

/// The default seam: applies nothing. The reducers slice replaces it with
/// the ported `ahp.ApplyActionToRoot`.
pub fn noop_root_reducer() -> RootReducer {
    Arc::new(|_, _| ReduceOutcome::NoOp)
}

/// Go `Channel`: the state behind a channel URI. The hub calls it under its
/// lock only, which therefore guards the state.
pub trait Channel: Send + Sync {
    /// Go `Channel.Snapshot`: aliases the live state; it is encoded before
    /// the lock is released (D-6: the port clones).
    fn snapshot(&self) -> SnapshotState;
    /// Go `Channel.Reduce`.
    fn reduce(&self, action: &StateAction) -> ReduceOutcome;
    /// Go `ch.(Follower)`: channels whose applied actions have consequences
    /// on other channels.
    fn follower(&self) -> Option<&dyn Follower> {
        None
    }
    /// Go `ch.(Releaser)`: channels that live while they have subscribers.
    fn releaser(&self) -> Option<&dyn Releaser> {
        None
    }
    /// Go's type assertions on a `Channel` (`ch.(*sessionChannel)`):
    /// features that look up their own channels return `Some(self)`.
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        None
    }
}

/// Go `Follower`: `Applied` runs right after the action is sent, in the same
/// transaction, so what it dispatches follows the action in every peer's
/// order.
pub trait Follower: Send + Sync {
    fn applied(&self, tx: &mut Tx<'_>, action: &StateAction);
}

/// Go `Releaser`: a channel that lives while it has subscribers — removed,
/// and released, once its last subscriber leaves, or at shutdown.
pub trait Releaser: Send + Sync {
    fn release(&self);
}

/// Go `loggedAction`: one sequenced action kept for reconnect replay.
struct LoggedAction {
    channel: URI,
    seq: i64,
    params: Vec<u8>,
}

/// Go `effectQueue`: runs the effects of a channel's actions in the order
/// the channel accepted them, outside the hub lock — an effect may block.
///
/// D-7: Go runs effects as bare `func()` on goroutines; the port's effects
/// are `Fn()` closures drained synchronously on the dispatching task, as
/// Go drains them on the connection's goroutine.
pub struct EffectQueue {
    /// Held while effects run.
    running: Mutex<()>,
    mu: Mutex<VecDeque<Arc<dyn Fn() + Send + Sync>>>,
}

impl EffectQueue {
    fn new() -> Self {
        Self {
            running: Mutex::new(()),
            mu: Mutex::new(VecDeque::new()),
        }
    }

    /// Go `effectQueue.push`.
    fn push(&self, effect: Arc<dyn Fn() + Send + Sync>) {
        self.mu
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(effect);
    }

    /// Go `effectQueue.next`.
    fn next(&self) -> Option<Arc<dyn Fn() + Send + Sync>> {
        self.mu.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
    }

    /// Go `drain`: runs once every effect queued before it was called has
    /// run, whichever caller ran it.
    pub fn drain(&self) {
        let _running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(effect) = self.next() {
            effect();
        }
    }
}

struct HubInner {
    seq: i64,
    root: Arc<Mutex<RootState>>,
    channels: HashMap<URI, Arc<dyn Channel>>,
    /// reborn is the seq when each channel whose URI named an earlier one
    /// was added: a client that saw no later seq may know only the earlier
    /// one, and gets snapshots. retired are the URIs of removed channels.
    reborn: HashMap<URI, i64>,
    retired: HashSet<URI>,
    log: VecDeque<LoggedAction>,
    log_bytes: usize,
    subs: HashMap<URI, HashSet<PeerKey>>,
    effects: HashMap<URI, Arc<EffectQueue>>,
}

/// Go `rootChannel`: the always-present root channel.
struct RootChannel {
    state: Arc<Mutex<RootState>>,
    reducer: RootReducer,
}

impl Channel for RootChannel {
    fn snapshot(&self) -> SnapshotState {
        SnapshotState::RootState(self.state.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }
    fn reduce(&self, action: &StateAction) -> ReduceOutcome {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (self.reducer)(&mut state, action)
    }
}

/// Go `Hub`.
pub struct Hub {
    mu: Mutex<HubInner>,
}

impl Hub {
    /// Go `newHub`, with the seam S-1 root reducer.
    pub fn new(root_reducer: RootReducer) -> Self {
        let root = Arc::new(Mutex::new(RootState::default()));
        let mut channels = HashMap::new();
        channels.insert(
            ROOT_RESOURCE_URI.to_string(),
            Arc::new(RootChannel {
                state: root.clone(),
                reducer: root_reducer,
            }) as Arc<dyn Channel>,
        );
        Self {
            mu: Mutex::new(HubInner {
                seq: 0,
                root,
                channels,
                reborn: HashMap::new(),
                retired: HashSet::new(),
                log: VecDeque::new(),
                log_bytes: 0,
                subs: HashMap::new(),
                effects: HashMap::new(),
            }),
        }
    }

    /// Go `Hub.Do`: runs fn atomically with every other change.
    pub fn r#do<R>(&self, f: impl FnOnce(&mut Tx<'_>) -> R) -> R {
        let mut inner = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut Tx { h: &mut inner })
    }

    /// Go `Hub.Dispatch`: applies a server-originated action.
    pub fn dispatch(&self, channel: URI, action: StateAction) {
        self.r#do(|tx| tx.dispatch(channel, action));
    }

    /// Go `Hub.Notify`: sends a protocol notification to a channel's
    /// subscribers.
    pub fn notify(&self, channel: URI, method: &str, params: Value) {
        self.r#do(|tx| tx.notify(&channel, method, params));
    }

    /// Go `Hub.Subscribed`: reports whether a channel has subscribers.
    pub fn subscribed(&self, channel: &URI) -> bool {
        let inner = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .subs
            .get(channel)
            .map(|peers| !peers.is_empty())
            .unwrap_or(false)
    }

    /// Go `Hub.dispatchClient`: validates and applies a client action,
    /// echoing it with its origin — or with a rejection reason — and queues
    /// its effect in the order the channel accepted it. Actions on unknown
    /// channels are ignored.
    pub(crate) fn dispatch_client(
        &self,
        from: &PeerKey,
        channel: &URI,
        action: &StateAction,
        origin: ActionOrigin,
        rule: &Rule,
    ) -> Result<Arc<EffectQueue>, ClientDispatchError> {
        let mut inner = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ch) = inner.channels.get(channel).cloned() else {
            return Err(ClientDispatchError::ChannelNotFound);
        };
        if let Some(validate) = &rule.validate {
            if let Err(e) = validate(ch.as_ref()) {
                inner.reject_locked(from, channel, action, &origin, &e.message);
                return Err(ClientDispatchError::Rejected(e.message));
            }
        }
        inner.dispatch_locked(channel, action, Some(origin), Some(from));
        let queue = inner
            .effects
            .entry(channel.to_string())
            .or_insert_with(|| Arc::new(EffectQueue::new()))
            .clone();
        if let Some(effect) = &rule.effect {
            queue.push(effect.clone());
        }
        Ok(queue)
    }

    /// Go `Hub.subscribe`: subscribes p to the channels that exist and
    /// hands their snapshots to respond. respond runs under the lock:
    /// whatever it sends precedes every later action on those channels.
    pub fn subscribe<F>(&self, p: PeerKey, uris: &[URI], respond: F)
    where
        F: FnOnce(i64, Vec<Snapshot>),
    {
        let mut inner = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        let (snapshots, _missing) = inner.subscribe_locked(&p, uris);
        let seq = inner.seq;
        respond(seq, snapshots);
    }

    /// Go `Hub.resume`: resubscribes a reconnecting peer. It replays the
    /// actions after lastSeen when the log still holds them all, else it
    /// hands out snapshots.
    pub fn resume<F>(&self, p: PeerKey, last_seen: i64, uris: &[URI], respond: F)
    where
        F: FnOnce(Option<Vec<Value>>, Vec<Snapshot>, Vec<URI>),
    {
        let mut inner = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        let (snapshots, missing) = inner.subscribe_locked(&p, uris);

        let oldest = inner.log.front().map(|entry| entry.seq).unwrap_or(inner.seq + 1);
        let recreated = snapshots.iter().any(|s| {
            inner
                .reborn
                .get(&s.resource)
                .map(|seq| *seq >= last_seen)
                .unwrap_or(false)
        });
        if last_seen > inner.seq || (last_seen + 1) < oldest || recreated {
            respond(None, snapshots, missing);
            return;
        }
        let wanted: HashSet<&str> = snapshots.iter().map(|s| s.resource.as_str()).collect();
        let mut replay = Vec::new();
        for entry in &inner.log {
            if entry.seq > last_seen && wanted.contains(entry.channel.as_str()) {
                match serde_json::from_slice::<Value>(&entry.params) {
                    Ok(value) => replay.push(value),
                    // Unencodable params never enter the log (see
                    // broadcast_action_locked), so this is unreachable.
                    Err(_) => replay.push(Value::Null),
                }
            }
        }
        respond(Some(replay), Vec::new(), missing);
    }

    /// Go `Hub.unsubscribe`.
    pub fn unsubscribe(&self, p: &PeerKey, uri: &URI) {
        let released = {
            let mut inner = self.mu.lock().unwrap_or_else(|e| e.into_inner());
            inner.leave_locked(p, uri)
        };
        if let Some(ch) = released {
            run_releaser(ch);
        }
    }

    /// Go `Hub.drop`: forgets every subscription of a connection. Renamed
    /// from `drop`: an inherent method named `drop` is unreachable through
    /// method-call syntax (rustc E0040 prefers `Drop::drop`).
    pub fn remove_peer(&self, p: &PeerKey) {
        let released = {
            let mut inner = self.mu.lock().unwrap_or_else(|e| e.into_inner());
            let uris: Vec<URI> = inner.subs.keys().cloned().collect();
            let mut released = Vec::new();
            for uri in uris {
                if let Some(ch) = inner.leave_locked(p, &uri) {
                    released.push(ch);
                }
            }
            released
        };
        for ch in released {
            run_releaser(ch);
        }
    }

    /// Go `Hub.ReleaseUnwatched`: releases a releasable channel nobody
    /// subscribes to.
    pub fn release_unwatched(&self, uri: &URI) {
        let released = {
            let mut inner = self.mu.lock().unwrap_or_else(|e| e.into_inner());
            let Some(ch) = inner.channels.get(uri).cloned() else {
                return;
            };
            if ch.releaser().is_none() {
                return;
            }
            if inner
                .subs
                .get(uri)
                .map(|peers| !peers.is_empty())
                .unwrap_or(false)
            {
                return;
            }
            inner.channels.remove(uri);
            ch
        };
        run_releaser(released);
    }

    /// Go `Hub.releaseAll` (shutdown): releases everything still releasable.
    pub(crate) fn release_all(&self) {
        let released = {
            let mut inner = self.mu.lock().unwrap_or_else(|e| e.into_inner());
            let uris: Vec<URI> = inner.channels.keys().cloned().collect();
            let mut released = Vec::new();
            for uri in uris {
                if let Some(ch) = inner.channels.get(&uri).cloned() {
                    if ch.releaser().is_some() {
                        released.push(ch);
                        inner.channels.remove(&uri);
                    }
                }
            }
            released
        };
        for ch in released {
            run_releaser(ch);
        }
    }
}

fn run_releaser(ch: Arc<dyn Channel>) {
    if let Some(releaser) = ch.releaser() {
        releaser.release();
    }
}

impl HubInner {
    /// Go `subscribeLocked`.
    fn subscribe_locked(&mut self, p: &PeerKey, uris: &[URI]) -> (Vec<Snapshot>, Vec<URI>) {
        let mut snapshots = Vec::new();
        let mut missing = Vec::new();
        for uri in uris {
            let Some(ch) = self.channels.get(uri).cloned() else {
                missing.push(uri.clone());
                continue;
            };
            self.subs.entry(uri.clone()).or_default().insert(p.clone());
            snapshots.push(Snapshot {
                resource: uri.clone(),
                state: ch.snapshot(),
                from_seq: self.seq,
            });
        }
        (snapshots, missing)
    }

    /// Go `leaveLocked`: unsubscribes p, and removes a releasable channel
    /// its last subscriber left, returning it (so the caller can release it
    /// outside the lock).
    // `PeerKey` keys on `Arc<Conn>` pointer identity (Go's `map[peer]` on
    // `*conn`): hash and eq read the address only, so Conn's interior
    // mutability never reorders the set — the lint's hazard cannot occur.
    #[allow(clippy::mutable_key_type)]
    fn leave_locked(&mut self, p: &PeerKey, uri: &URI) -> Option<Arc<dyn Channel>> {
        let peers = self.subs.get_mut(uri)?;
        if !peers.contains(p) {
            return None;
        }
        peers.remove(p);
        let ch = self.channels.get(uri).cloned()?;
        if ch.releaser().is_none() || !peers.is_empty() {
            return None;
        }
        self.channels.remove(uri);
        self.subs.remove(uri);
        Some(ch)
    }

    /// Go `Tx.Dispatch` (server-originated): actions the reducer ignores
    /// are not sent — they would change nothing for clients either.
    fn dispatch(&mut self, channel: &URI, action: &StateAction) {
        self.dispatch_locked(channel, action, None, None);
    }

    /// Go `Hub.dispatchLocked`: applies an action, and sends it to the
    /// channel's subscribers and to `from`, the client that sent it, which
    /// may answer a channel it does not subscribe to.
    fn dispatch_locked(
        &mut self,
        channel: &URI,
        action: &StateAction,
        origin: Option<ActionOrigin>,
        from: Option<&PeerKey>,
    ) {
        let Some(ch) = self.channels.get(channel).cloned() else {
            return;
        };
        // Encoded before reducing: Go's reducers keep pointers into the
        // action and mutate them later (deltas append to a part's content);
        // the port encodes first as well (D-6).
        let Ok(encoded) = serde_json::to_vec(action) else {
            tracing::error!(channel = %channel, "Dropping unencodable AHP action");
            return;
        };
        let applied = ch.reduce(action) == ReduceOutcome::Applied;
        if !applied && origin.is_none() {
            return;
        }
        let envelope = ActionEnvelope {
            origin,
            ..ActionEnvelope::default()
        };
        self.broadcast_action_locked(channel, envelope, &encoded, from);
        if applied {
            if let Some(follower) = ch.follower() {
                follower.applied(&mut Tx { h: self }, action);
            }
        }
    }

    /// Go `Hub.rejectLocked`.
    fn reject_locked(
        &mut self,
        from: &PeerKey,
        channel: &URI,
        action: &StateAction,
        origin: &ActionOrigin,
        reason: &str,
    ) {
        let Ok(encoded) = serde_json::to_vec(action) else {
            return;
        };
        let envelope = ActionEnvelope {
            origin: Some(origin.clone()),
            rejection_reason: Some(reason.to_string()),
            ..ActionEnvelope::default()
        };
        self.broadcast_action_locked(channel, envelope, &encoded, Some(from));
    }

    /// Go `Hub.broadcastActionLocked`: sequences an envelope and sends it
    /// to the channel's subscribers, and to `also` when it is not one of
    /// them. The params key order differs from Go's (serde_json maps are
    /// ordered); the JSON is semantically identical.
    fn broadcast_action_locked(
        &mut self,
        channel: &URI,
        envelope: ActionEnvelope,
        action: &[u8],
        also: Option<&PeerKey>,
    ) {
        self.seq += 1;
        let Ok(action_value) = serde_json::from_slice::<Value>(action) else {
            return;
        };
        let mut params = serde_json::Map::new();
        params.insert(
            "channel".to_string(),
            Value::String(channel.clone()),
        );
        params.insert("action".to_string(), action_value);
        params.insert("serverSeq".to_string(), Value::from(self.seq));
        if let Some(origin) = &envelope.origin {
            if let Ok(value) = serde_json::to_value(origin) {
                params.insert("origin".to_string(), value);
            }
        }
        if let Some(reason) = &envelope.rejection_reason {
            params.insert(
                "rejectionReason".to_string(),
                Value::String(reason.clone()),
            );
        }
        let Ok(params_bytes) = serde_json::to_vec(&Value::Object(params)) else {
            return;
        };
        self.log.push_back(LoggedAction {
            channel: channel.clone(),
            seq: self.seq,
            params: params_bytes.clone(),
        });
        self.log_bytes += params_bytes.len();
        let mut drop = 0usize;
        while self.log.len() - drop > REPLAY_CAPACITY || self.log_bytes > REPLAY_BYTES {
            self.log_bytes -= self.log[drop].params.len();
            drop += 1;
        }
        self.log.drain(0..drop);
        let frame = notification_frame("action", &params_bytes);
        if let Some(peers) = self.subs.get(channel) {
            for peer in peers {
                peer.send(frame.clone());
            }
        }
        if let Some(also) = also {
            let subscribed = self
                .subs
                .get(channel)
                .map(|peers| peers.contains(also))
                .unwrap_or(false);
            if !subscribed {
                also.send(frame);
            }
        }
    }

    /// Go `Tx.Notify`.
    fn notify(&self, channel: &URI, method: &str, params: Value) {
        let Ok(encoded) = serde_json::to_vec(&params) else {
            return;
        };
        let frame = notification_frame(method, &encoded);
        if let Some(peers) = self.subs.get(channel) {
            for peer in peers {
                peer.send(frame.clone());
            }
        }
    }
}

/// Go `Tx`: the hub's state while its lock is held. Valid only during the
/// call that hands it out.
pub struct Tx<'a> {
    h: &'a mut HubInner,
}

impl<'a> Tx<'a> {
    /// Go `Tx.Root`: the root state. Features change it through actions,
    /// except while the host is assembled, before it serves.
    ///
    /// Caveat (D-6): do not hold the guard across a dispatch — the root
    /// channel locks the same state under the hub lock.
    pub fn root(&self) -> std::sync::MutexGuard<'_, RootState> {
        self.h
            .root
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Go `Tx.Channel`: the state behind uri, or None.
    pub fn channel(&self, uri: &URI) -> Option<Arc<dyn Channel>> {
        self.h.channels.get(uri).cloned()
    }

    /// Go `Tx.Channels`: every channel, in no order.
    pub fn channels(&self) -> Vec<(URI, Arc<dyn Channel>)> {
        self.h
            .channels
            .iter()
            .map(|(uri, ch)| (uri.clone(), ch.clone()))
            .collect()
    }

    /// Go `Tx.Add`.
    pub fn add(&mut self, uri: URI, ch: Arc<dyn Channel>) -> Result<(), HubError> {
        if self.h.channels.contains_key(&uri) {
            return Err(HubError::ChannelExists);
        }
        self.h.channels.insert(uri.clone(), ch);
        if self.h.retired.remove(&uri) {
            self.h.reborn.insert(uri, self.h.seq);
        }
        Ok(())
    }

    /// Go `Tx.Remove`: closes a channel; its subscribers stop hearing from
    /// it.
    pub fn remove(&mut self, uri: &URI) {
        if uri == ROOT_RESOURCE_URI {
            return;
        }
        self.h.channels.remove(uri);
        self.h.reborn.remove(uri);
        self.h.retired.insert(uri.clone());
        self.h.subs.remove(uri);
        self.h.effects.remove(uri);
    }

    /// Go `Tx.Dispatch`: applies a server-originated action.
    pub fn dispatch(&mut self, channel: URI, action: StateAction) {
        self.h.dispatch(&channel, &action);
    }

    /// Go `Tx.Notify`: sends a protocol notification to a channel's
    /// subscribers.
    pub fn notify(&self, channel: &URI, method: &str, params: Value) {
        self.h.notify(channel, method, params);
    }
}