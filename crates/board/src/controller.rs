//! Port of docker-agent `pkg/board/controller.go`: keeps each card in sync
//! with its agent's control plane. One watcher task per card tails the
//! session event stream and mirrors the running/waiting status and the
//! title into the store, reconnecting — and relaunching the tmux session if
//! the agent died — as needed.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use anyhow::{anyhow, Result};
use ruagent_core::Context;
use tokio::sync::{oneshot, Mutex as AsyncMutex};

use crate::client::{
    Client, Event, SessionClient, EVENT_ERROR, EVENT_GAP, EVENT_RUNTIME_PAUSED,
    EVENT_SESSION_EXITED, EVENT_SESSION_TITLE, EVENT_STREAM_STARTED, EVENT_STREAM_STOPPED,
    EVENT_USER_MESSAGE, REASON_NORMAL,
};
use crate::git::upstream_base;
use crate::model::{new_id, socket_path, Card, CardStatus};
use crate::store::Store;
use crate::tmux::{SessionLaunch, SessionManager};
use crate::BoardError;

/// Paces reconnect and relaunch attempts (Go `retryDelay`).
pub const RETRY_DELAY: Duration = Duration::from_millis(500);
/// Paces the watcher of a card whose agent keeps crashing at startup (Go
/// `cappedRetryDelay`): the card is red and only a user action revives it,
/// so polling every retryDelay would waste a tmux fork per tick.
pub const CAPPED_RETRY_DELAY: Duration = Duration::from_secs(5);
/// Bounds a single snapshot request so a wedged server cannot block a
/// watcher forever (Go `snapshotTimeout`).
pub const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(10);
/// Bounds a single follow-up delivery (Go `followupTimeout`).
pub const FOLLOWUP_TIMEOUT: Duration = Duration::from_secs(10);
/// Bounds the control-plane probe behind "attach" so the user gets quick
/// feedback instead of hanging (Go `readyProbeTimeout`).
pub const READY_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// How many consecutive agent deaths — before the control plane ever
/// answers — the watcher tolerates. At the cap the agent is crashing
/// deterministically (bad config, missing key…): relaunching again would
/// only kill the dead pane holding the error output, so the watcher goes
/// red and leaves the pane for inspection. A successful snapshot or a
/// user-initiated (prompt-bearing) relaunch resets the count (Go
/// `maxLaunchFailures`).
pub const MAX_LAUNCH_FAILURES: i32 = 3;

/// Builds the control-plane client for a card's session (Go `clientFor`).
type ClientFactory =
    Arc<dyn Fn(String, String) -> Arc<dyn SessionClient> + Send + Sync>;

/// Keeps each card in sync with its agent's control plane.
pub struct Controller {
    /// The board-lifetime context watchers derive from; they are started
    /// lazily (start) after construction, so it is held here rather than
    /// passed.
    ctx: Context,
    store: Arc<Store>,
    sessions: Arc<dyn SessionManager>,
    on_changed: Arc<dyn Fn() + Send + Sync>,
    client_factory: StdMutex<ClientFactory>,

    mu: StdMutex<Inner>,

    /// Serializes session relaunches. A watcher's background resume and a
    /// prompt-bearing relaunch (sendPrompt) can otherwise race: one kills
    /// the session the other just created, dropping its prompt. Async
    /// because relaunch awaits the session manager.
    relaunch_mu: AsyncMutex<()>,
}

/// Tracks a running watch task so it can be cancelled and waited on.
struct Watcher {
    cancel: tokio_util::sync::CancellationToken,
    done: oneshot::Receiver<()>,
}

struct Inner {
    watchers: HashMap<String, Watcher>,
    /// Per-card recovery state. It lives on the controller — not in the
    /// watcher loop — so user-initiated relaunches (sendPrompt), which run
    /// outside the watcher, can read and update it too.
    cards: HashMap<String, CardState>,
}

/// The controller's per-card recovery state, guarded by `Controller::mu`.
#[derive(Default)]
struct CardState {
    /// Marks a card whose latest launch carried an initial prompt: a first
    /// turn is imminent, so the watcher keeps it "starting" until the event
    /// stream reports it instead of flashing "ready" first.
    expect_turn: bool,
    /// Counts consecutive agent deaths before the control plane ever
    /// answered. A user-initiated relaunch resets it to give the agent a
    /// fresh set of attempts after the cap tripped.
    launch_failures: i32,
    /// Keeps the last failed relaunch's error. When a session cannot even
    /// be recreated there is no dead pane to attach to and read, so this is
    /// the only record of why the card went red. Stored as a message (Go
    /// keeps the `error` value; identity checks never inspect it).
    launch_error: Option<String>,
}

impl Controller {
    /// Builds a controller with the production client factory (Go
    /// `newController`).
    pub fn new(
        ctx: Context,
        store: Arc<Store>,
        sessions: Arc<dyn SessionManager>,
        on_changed: Arc<dyn Fn() + Send + Sync>,
    ) -> Arc<Controller> {
        Arc::new(Controller {
            ctx,
            store,
            sessions,
            on_changed,
            client_factory: StdMutex::new(Arc::new(|socket, session| {
                Arc::new(Client::new(socket, session)) as Arc<dyn SessionClient>
            })),
            mu: StdMutex::new(Inner {
                watchers: HashMap::new(),
                cards: HashMap::new(),
            }),
            relaunch_mu: AsyncMutex::new(()),
        })
    }

    /// Swaps the client factory (Go's `c.clientFor = …`), used by tests to
    /// inject fakes without real sockets.
    pub fn set_client_factory(
        &self,
        factory: impl Fn(String, String) -> Arc<dyn SessionClient>
        + Send
        + Sync
        + 'static,
    ) {
        *self
            .client_factory
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Arc::new(factory);
    }

    fn client_for(&self, socket: String, session: String) -> Arc<dyn SessionClient> {
        // Clone the factory Arc out from under the guard (cloning the guard
        // itself is not possible: MutexGuard is not Clone).
        let factory = self
            .client_factory
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        factory(socket, session)
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.mu.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts a watcher for every existing card. Called on startup so the
    /// board reattaches to sessions still running in tmux (Go
    /// `ReconcileAll`).
    pub fn reconcile_all(self: &Arc<Self>) {
        for card in self.store.list_cards() {
            self.start(&card);
        }
    }

    /// Ensures a watcher is running for the card. Idempotent (Go `Start`).
    pub fn start(self: &Arc<Self>, card: &Card) {
        let mut inner = self.lock_inner();
        if inner.watchers.contains_key(&card.id) {
            return;
        }
        let wctx = self.ctx.child();
        let token = wctx.cancel.clone();
        let (tx, rx) = oneshot::channel();
        inner.watchers.insert(
            card.id.clone(),
            Watcher {
                cancel: token,
                done: rx,
            },
        );
        drop(inner);
        let this = Arc::clone(self);
        let id = card.id.clone();
        tokio::spawn(async move {
            this.watch(wctx, &id).await;
            let _ = tx.send(());
        });
    }

    /// Records that the card's agent was just launched with an initial
    /// prompt, so its first turn is imminent (Go `ExpectTurn`).
    pub fn expect_turn(&self, card_id: &str) {
        self.set_expect_turn(card_id, true);
    }

    fn set_expect_turn(&self, card_id: &str, expect: bool) {
        self.lock_inner()
            .cards
            .entry(card_id.to_string())
            .or_default()
            .expect_turn = expect;
    }

    fn turn_expected(&self, card_id: &str) -> bool {
        self.lock_inner()
            .cards
            .get(card_id)
            .is_some_and(|s| s.expect_turn)
    }

    /// Records one more agent death before the control plane ever answered,
    /// and returns the updated consecutive count (Go `launchFailed`).
    fn launch_failed(&self, card_id: &str) -> i32 {
        let mut inner = self.lock_inner();
        let s = inner.cards.entry(card_id.to_string()).or_default();
        s.launch_failures += 1;
        s.launch_failures
    }

    fn reset_launch_failures(&self, card_id: &str) {
        if let Some(s) = self.lock_inner().cards.get_mut(card_id) {
            s.launch_failures = 0;
        }
    }

    fn set_launch_error(&self, card_id: &str, err: Option<String>) {
        self.lock_inner()
            .cards
            .entry(card_id.to_string())
            .or_default()
            .launch_error = err;
    }

    /// Returns the last failed relaunch's error for the card, or None. It
    /// explains why an errored card may have no session left to attach to
    /// (Go `LaunchError`).
    pub fn launch_error(&self, card_id: &str) -> Option<String> {
        self.lock_inner()
            .cards
            .get(card_id)
            .and_then(|s| s.launch_error.clone())
    }

    /// Cancels the card's watcher and waits for it to exit. Waiting matters:
    /// it guarantees the watcher cannot relaunch the session after the caller
    /// goes on to tear it down (kill the tmux session, remove the worktree),
    /// which would otherwise leave an orphaned session. The card's controller
    /// state is dropped only after the wait, so a watcher mid-relaunch cannot
    /// re-add entries behind the cleanup (Go `Stop`).
    pub async fn stop(&self, card_id: &str) {
        let w = { self.lock_inner().watchers.remove(card_id) };
        if let Some(w) = w {
            w.cancel.cancel();
            let _ = w.done.await;
        }
        self.forget(card_id);
    }

    /// Drops all per-card controller state (Go `forget`).
    fn forget(&self, card_id: &str) {
        self.lock_inner().cards.remove(card_id);
    }

    /// Keeps one card mirrored to its control plane: snapshot to resync,
    /// then tail events; on a drop, reconnect; if the agent is gone, relaunch
    /// and resume (Go `watch`).
    async fn watch(&self, ctx: Context, card_id: &str) {
        while !ctx.is_cancelled() {
            let card = match self.store.get_card(card_id) {
                Ok(c) => c,
                // Card deleted (Go: errors.Is ErrCardNotFound).
                Err(e) if e.is::<BoardError>() => return,
                Err(_) => {
                    if self.sleep_ctx(&ctx, RETRY_DELAY).await {
                        return;
                    }
                    continue;
                }
            };
            let client = self.client_for(
                socket_path(&card.agent_session)
                    .to_string_lossy()
                    .into_owned(),
                card.agent_session.clone(),
            );

            let snap_ctx = ctx.child();
            let snap_res = tokio::time::timeout(SNAPSHOT_TIMEOUT, client.snapshot(&snap_ctx)).await;
            snap_ctx.cancel.cancel();
            let snap = match snap_res {
                Ok(Ok(s)) => Some(s),
                _ => None,
            };
            let Some(snap) = snap else {
                // The control plane is unreachable. If the agent's tmux pane
                // is gone, relaunch to resume; otherwise it is still starting,
                // so just wait and retry. An agent that keeps dying before
                // ever answering is crashing at startup: surface the failure
                // instead of silently relaunching forever, and stop killing
                // the dead pane so the user can attach and read the agent's
                // last output.
                let mut delay = RETRY_DELAY;
                let alive = self.sessions.alive(&card.session).await.ok();
                if alive == Some(false) {
                    if self.launch_failed(card_id) >= MAX_LAUNCH_FAILURES {
                        self.set_status(card_id, CardStatus::error());
                        delay = CAPPED_RETRY_DELAY;
                    } else {
                        self.resume(&card).await;
                    }
                } else if card.status.starting_up() {
                    // The agent is up but has not answered yet: report how
                    // far its startup got, so a stuck launch shows where it
                    // stopped.
                    self.set_status(card_id, startup_phase(&card));
                }
                if self.sleep_ctx(&ctx, delay).await {
                    return;
                }
                continue;
            };
            self.reset_launch_failures(card_id);

            if !snap.title.is_empty() {
                self.set_title(card_id, &snap.title);
            }

            // The control plane answers: the agent has started. If the card
            // is still in a startup phase, default to waiting; the event
            // replay below promptly corrects it if a turn is already
            // underway. Checking the loop-top read is safe: besides this
            // watcher, the only other status writer (relaunch) writes
            // StatusStarting, a startup phase. Exception: a launch that
            // carried an initial prompt is about to run its first turn, so
            // the card stays "starting" until stream_started flips it to
            // running — flashing "ready" before the first turn would
            // misreport when the card is really done.
            if card.status.starting_up() && !self.turn_expected(card_id) {
                self.set_status(card_id, CardStatus::waiting());
            }

            // Derive the running state from the event stream. Tail from the
            // start of the buffer (since 0) so the whole backlog is replayed:
            // a turn that began before this watcher connected is still seen
            // and keeps the card running.
            //
            // A turn can spawn nested streams: every sub-agent and skill
            // emits its own stream_started/stream_stopped pair. The depth
            // keeps the card running until the outermost stream stops.
            // Delivery of stream events is best-effort, so user_message —
            // emitted only for real user turns, right before the turn's
            // outermost stream_started — is the recovery point that resets a
            // drifted depth.
            let mut depth: u32 = 0;
            // failed marks that the current turn emitted an error event. It
            // is applied immediately (the error event is delivered reliably,
            // the stream_stopped that follows is not), and cleared when the
            // outermost stop reports a "normal" completion or a new turn
            // begins.
            let mut failed = false;
            // paused marks that the run loop is blocked on /pause. There is
            // no matching resume event, so any subsequent event — the loop
            // emits nothing while blocked — means the session resumed.
            let mut paused = false;

            // Events at or below the snapshot's seq are replayed history.
            // Their intermediate statuses must not be broadcast on every
            // reconnect — a long-resolved error would flash the card red each
            // time — so they only update the derived state, which is applied
            // once, when the replay catches up with the snapshot. Replayed
            // titles are dropped entirely: the snapshot's title already
            // reflects them.
            let mut replaying = snap.last_event_seq > 0;
            let mut replay_status: Option<CardStatus> = None;
            // Shared with the event callback: a plain `bool` would be captured
            // by copy (Copy type), so the callback's write would never reach
            // the read below — session_exited must actually resume the agent.
            let exited = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let exited_flag = Arc::clone(&exited);
            let last_seq = snap.last_event_seq;
            let id = card_id.to_string();

            macro_rules! flush_replay {
                () => {{
                    replaying = false;
                    if let Some(s) = replay_status.take() {
                        self.set_status(&id, s);
                    }
                }};
            }
            macro_rules! set_status {
                ($status:expr) => {{
                    if replaying {
                        replay_status = Some($status);
                    } else {
                        self.set_status(&id, $status);
                    }
                }};
            }

            let mut on_event = move |ev: Event| -> bool {
                if replaying && (ev.seq == 0 || ev.seq > last_seq) {
                    flush_replay!(); // past the snapshot: this event is live
                }
                match ev.ty.as_str() {
                    EVENT_GAP => return false, // resume point evicted: reconnect and re-snapshot
                    EVENT_SESSION_EXITED => {
                        exited_flag.store(true, std::sync::atomic::Ordering::Relaxed);
                        return false;
                    }
                    EVENT_USER_MESSAGE => {
                        // A new user turn begins: any leftover depth is drift
                        // from dropped stream events. Resync here so one lost
                        // stop cannot leave the card stuck running forever.
                        depth = 0;
                        failed = false;
                    }
                    EVENT_STREAM_STARTED => {
                        failed = false;
                        paused = false;
                        self.set_expect_turn(&id, false); // the expected turn arrived
                        depth += 1;
                        set_status!(CardStatus::running());
                    }
                    EVENT_ERROR => {
                        failed = true;
                        paused = false;
                        set_status!(CardStatus::error());
                    }
                    EVENT_STREAM_STOPPED => {
                        paused = false;
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            // The outermost stream ended: a "normal" reason
                            // means the turn completed even if a nested
                            // sub-agent errored along the way, so the sticky
                            // error is cleared. Any other reason leaves a
                            // failed turn red.
                            if ev.reason == REASON_NORMAL {
                                failed = false;
                            }
                            if !failed {
                                set_status!(CardStatus::waiting());
                            }
                        }
                    }
                    EVENT_RUNTIME_PAUSED => {
                        paused = true;
                        set_status!(CardStatus::paused());
                    }
                    EVENT_SESSION_TITLE => {
                        if !replaying {
                            self.set_title(&id, &ev.title);
                        }
                    }
                    // The run loop emits nothing while blocked on /pause, so
                    // any other event means the session resumed mid-turn.
                    _ => {
                        if paused {
                            paused = false;
                            set_status!(CardStatus::running());
                        }
                    }
                }
                if replaying && ev.seq == last_seq {
                    flush_replay!(); // caught up with the snapshot
                }
                true
            };
            // Stream errors are ignored: the loop re-snapshots and reconnects.
            let _ = client.stream_events(&ctx, 0, &mut on_event).await;

            if exited.load(std::sync::atomic::Ordering::Relaxed) && !ctx.is_cancelled() {
                // The agent process ended; resume it so the card stays usable.
                self.resume(&card).await;
            }
            if self.sleep_ctx(&ctx, RETRY_DELAY).await {
                return;
            }
        }
    }

    /// Relaunches the card's session in the background recovery paths (dead
    /// pane, session_exited). A session that cannot even be recreated (tmux
    /// failure, missing worktree…) is surfaced as an errored card rather than
    /// left "starting" forever; a deleted card is not stamped (Go `resume`).
    pub(crate) async fn resume(&self, card: &Card) {
        if let Err(e) = self.relaunch(card, "").await {
            let not_found = e
                .downcast_ref::<BoardError>()
                .is_some_and(|b| matches!(b, BoardError::CardNotFound(_)));
            if !not_found {
                self.set_status(&card.id, CardStatus::error());
            }
        }
    }

    /// Writes only the status field, and only on change, notifying so the UI
    /// refreshes (Go `setStatus`).
    fn set_status(&self, card_id: &str, status: CardStatus) {
        if let Ok(true) = self.store.update_card_status(card_id, status) {
            (self.on_changed)();
        }
    }

    /// Writes only the title field, and only on change (Go `setTitle`).
    fn set_title(&self, card_id: &str, title: &str) {
        if let Ok(true) = self.store.update_card_title(card_id, title) {
            (self.on_changed)();
        }
    }

    /// Reports whether the card's agent control plane answers, i.e. the agent
    /// process has really started and its UI is worth attaching to; otherwise
    /// the session still shows the bare launch command (Go `Ready`).
    pub async fn ready(&self, card: &Card) -> bool {
        let client = self.client_for(
            socket_path(&card.agent_session)
                .to_string_lossy()
                .into_owned(),
            card.agent_session.clone(),
        );
        let ctx = self.ctx.child();
        let res = tokio::time::timeout(READY_PROBE_TIMEOUT, client.snapshot(&ctx)).await;
        ctx.cancel.cancel();
        matches!(res, Ok(Ok(_)))
    }

    /// Delivers a prompt to the card's agent through the control plane (Go
    /// `SendPrompt`). The follow-up carries an idempotency key so the control
    /// plane can dedupe a retried delivery. If the follow-up fails only
    /// because the agent (or its tmux session) is gone, the session is
    /// relaunched with the prompt as its next message; any other failure
    /// (busy, queue full, timeout) is surfaced rather than destroying a live
    /// session.
    pub async fn send_prompt(&self, card: &Card, prompt: &str) -> Result<()> {
        if prompt.is_empty() {
            return Ok(());
        }
        let client = self.client_for(
            socket_path(&card.agent_session)
                .to_string_lossy()
                .into_owned(),
            card.agent_session.clone(),
        );
        let ctx = self.ctx.child();
        let res =
            tokio::time::timeout(FOLLOWUP_TIMEOUT, client.followup(&ctx, &new_id(), prompt)).await;
        ctx.cancel.cancel();
        let outcome = match res {
            Ok(r) => r,
            Err(_) => Err(anyhow!("followup timed out")),
        };
        if let Err(e) = outcome {
            // Surface anything but a dead session; a dead one gets relaunched
            // with the prompt below.
            if matches!(self.sessions.alive(&card.session).await, Ok(true) | Err(_)) {
                return Err(anyhow!(e).context("deliver prompt"));
            }
        }
        self.relaunch(card, prompt).await
    }

    /// Recreates the card's tmux session under the same name, resuming the
    /// same docker-agent session (and its worktree) on the same
    /// control-plane socket. A non-empty prompt is delivered as the resumed
    /// session's next message (Go `relaunch`).
    pub(crate) async fn relaunch(&self, card: &Card, prompt: &str) -> Result<()> {
        let _guard = self.relaunch_mu.lock().await;

        // The card may have been deleted while this relaunch was pending
        // (sendPrompt runs outside the watcher, so stop does not cover it).
        // Teardown holds the same lock, so after this check the session
        // cannot be resurrected behind a delete.
        self.store.get_card(&card.id)?;

        // A concurrent relaunch may have already resurrected the session; a
        // plain resume must not kill it (and drop its queued prompt) just to
        // start over. A prompt-bearing relaunch proceeds: its prompt must be
        // delivered, and the session it kills is one that just rejected the
        // follow-up.
        if prompt.is_empty() && self.sessions.alive(&card.session).await.ok() == Some(true) {
            return Ok(());
        }

        let _ = self.sessions.kill_session(&card.session).await;
        let socket = socket_path(&card.agent_session);
        // A killed agent leaves its control-plane socket file behind. Remove
        // it so the resumed run can bind --listen; otherwise the new agent
        // fails to start and the card stays stuck "starting".
        let _ = std::fs::remove_file(&socket);
        // docker agent creates the worktree on the first launch; if that
        // launch died before it did, resuming from the worktree directory
        // would fail. Launch from the repository again so --worktree
        // (re)creates it. Only a confirmed absence takes the fallback:
        // recreating an existing worktree fails, so a transient stat error
        // must not reroute the launch.
        let (mut work_dir, mut worktree_name, mut worktree_base) =
            (card.worktree.clone(), String::new(), String::new());
        if !card.worktree.is_empty() {
            match std::fs::metadata(&card.worktree) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    work_dir = card.repo_path.clone();
                    worktree_name = Path::new(&card.worktree)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    worktree_base = upstream_base(&self.ctx, &card.repo_path).await;
                }
                _ => {}
            }
        }
        let err = self
            .sessions
            .new_session(SessionLaunch {
                name: card.session.clone(),
                work_dir,
                agent: card.agent.clone(),
                agent_session: card.agent_session.clone(),
                listen_socket: socket.to_string_lossy().into_owned(),
                worktree_name,
                worktree_base,
                prompt: prompt.to_string(),
            })
            .await
            .err();
        self.set_launch_error(&card.id, err.as_ref().map(|e| e.to_string()));
        if err.is_none() {
            // The agent is launching again: show it as starting until its
            // control plane answers and the event stream drives the status.
            self.set_expect_turn(&card.id, !prompt.is_empty());
            if !prompt.is_empty() {
                // A user asked for this relaunch: give the agent a fresh set
                // of startup attempts even if the crash-loop cap tripped
                // before.
                self.reset_launch_failures(&card.id);
            }
            self.set_status(&card.id, CardStatus::starting());
        }
        match err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Kills the card's tmux session under the relaunch lock, so an in-flight
    /// relaunch cannot recreate a session the caller is tearing down (Go
    /// `Teardown`). The caller must have removed the card from the store
    /// first: that is what makes a later relaunch abort instead of
    /// resurrecting the session. The card's controller state is dropped again
    /// here: a sendPrompt relaunch runs outside the watcher (so stop does not
    /// wait for it) and may have re-added entries; holding the lock guarantees
    /// it has finished.
    pub async fn teardown(&self, card: &Card) {
        let _guard = self.relaunch_mu.lock().await;
        let _ = self.sessions.kill_session(&card.session).await;
        self.forget(&card.id);
    }

    /// Waits for `d` or until ctx is done, reporting whether ctx was done
    /// (Go `sleep`).
    async fn sleep_ctx(&self, ctx: &Context, d: Duration) -> bool {
        tokio::select! {
            _ = ctx.cancelled() => true,
            _ = tokio::time::sleep(d) => false,
        }
    }
}

/// Derives how far a launching agent got from the milestones it materializes
/// on disk: the worktree first, then the control-plane socket. Relaunch
/// removes the stale socket before starting, so within one launch the phase
/// only moves forward (Go `startupPhase`).
pub(crate) fn startup_phase(card: &Card) -> CardStatus {
    if std::fs::metadata(socket_path(&card.agent_session)).is_ok() {
        return CardStatus::attaching();
    }
    if std::fs::metadata(&card.worktree).is_ok() {
        return CardStatus::loading();
    }
    CardStatus::starting()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicI32, Ordering};

    use super::*;
    use crate::client::Snapshot;

    // ------------------------------------------------------------------
    // Fakes (port of controller_test.go's fakeSessions & friends)
    // ------------------------------------------------------------------

    #[derive(Default)]
    struct FakeSessions;

    #[async_trait::async_trait]
    impl SessionManager for FakeSessions {
        async fn new_session(&self, _launch: SessionLaunch) -> Result<()> {
            Ok(())
        }
        async fn kill_session(&self, _name: &str) -> Result<()> {
            Ok(())
        }
        async fn alive(&self, _name: &str) -> Result<bool> {
            Ok(true)
        }
        async fn exists(&self, _name: &str) -> Result<bool> {
            Ok(true)
        }
    }

    /// Replays a scripted event stream, then blocks like a live connection
    /// until the watcher is cancelled.
    #[derive(Clone, Default)]
    struct FakeClient {
        snap: Snapshot,
        events: Vec<Event>,
    }

    #[async_trait::async_trait]
    impl SessionClient for FakeClient {
        async fn snapshot(&self, _ctx: &Context) -> Result<Snapshot> {
            Ok(self.snap.clone())
        }
        async fn followup(&self, _ctx: &Context, _key: &str, _msg: &str) -> Result<()> {
            Ok(())
        }
        async fn stream_events(
            &self,
            ctx: &Context,
            _since: u64,
            on_event: &mut (dyn FnMut(Event) -> bool + Send),
        ) -> Result<()> {
            for ev in self.events.clone() {
                if !on_event(ev) {
                    return Ok(());
                }
            }
            ctx.cancelled().await;
            Err(anyhow!("context canceled"))
        }
    }

    /// Counts session creations so tests can assert whether a relaunch
    /// really happened.
    #[derive(Default)]
    struct RecordingSessions {
        alive: bool,
        new_sessions: AtomicI32,
    }

    #[async_trait::async_trait]
    impl SessionManager for RecordingSessions {
        async fn new_session(&self, _launch: SessionLaunch) -> Result<()> {
            self.new_sessions.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn kill_session(&self, _name: &str) -> Result<()> {
            Ok(())
        }
        async fn alive(&self, _name: &str) -> Result<bool> {
            Ok(self.alive)
        }
        async fn exists(&self, _name: &str) -> Result<bool> {
            Ok(self.alive)
        }
    }

    /// Simulates an agent whose control plane never comes up.
    struct DownClient;

    #[async_trait::async_trait]
    impl SessionClient for DownClient {
        async fn snapshot(&self, _ctx: &Context) -> Result<Snapshot> {
            Err(anyhow!("connection refused"))
        }
        async fn stream_events(
            &self,
            _ctx: &Context,
            _since: u64,
            _on_event: &mut (dyn FnMut(Event) -> bool + Send),
        ) -> Result<()> {
            Err(anyhow!("connection refused"))
        }
        async fn followup(&self, _ctx: &Context, _key: &str, _msg: &str) -> Result<()> {
            Err(anyhow!("connection refused"))
        }
    }

    /// Simulates an agent that dies at startup: the session is never alive,
    /// and creating a new one optionally fails too.
    #[derive(Default)]
    struct CrashingSessions {
        new_err: Option<String>,
        new_sessions: AtomicI32,
    }

    #[async_trait::async_trait]
    impl SessionManager for CrashingSessions {
        async fn new_session(&self, _launch: SessionLaunch) -> Result<()> {
            self.new_sessions.fetch_add(1, Ordering::SeqCst);
            match &self.new_err {
                Some(m) => Err(anyhow!(m.clone())),
                None => Ok(()),
            }
        }
        async fn kill_session(&self, _name: &str) -> Result<()> {
            Ok(())
        }
        async fn alive(&self, _name: &str) -> Result<bool> {
            Ok(false)
        }
        async fn exists(&self, _name: &str) -> Result<bool> {
            Ok(false)
        }
    }

    /// Fails its first snapshots, then behaves like a healthy agent replaying
    /// the given events.
    struct FlakyClient {
        failures: AtomicI32,
        healthy: FakeClient,
    }

    #[async_trait::async_trait]
    impl SessionClient for FlakyClient {
        async fn snapshot(&self, ctx: &Context) -> Result<Snapshot> {
            // Go: `if f.failures.Add(-1) >= 0 { fail }`.
            if self.failures.fetch_sub(1, Ordering::SeqCst) >= 0 {
                return Err(anyhow!("connection refused"));
            }
            self.healthy.snapshot(ctx).await
        }
        async fn stream_events(
            &self,
            ctx: &Context,
            since: u64,
            on_event: &mut (dyn FnMut(Event) -> bool + Send),
        ) -> Result<()> {
            self.healthy.stream_events(ctx, since, on_event).await
        }
        async fn followup(&self, ctx: &Context, key: &str, msg: &str) -> Result<()> {
            self.healthy.followup(ctx, key, msg).await
        }
    }

    /// Records the arguments of the last newSession call.
    #[derive(Default)]
    struct ArgSessions {
        last: StdMutex<Option<SessionLaunch>>,
    }

    #[async_trait::async_trait]
    impl SessionManager for ArgSessions {
        async fn new_session(&self, launch: SessionLaunch) -> Result<()> {
            *self.last.lock().unwrap() = Some(launch);
            Ok(())
        }
        async fn kill_session(&self, _name: &str) -> Result<()> {
            Ok(())
        }
        async fn alive(&self, _name: &str) -> Result<bool> {
            Ok(false)
        }
        async fn exists(&self, _name: &str) -> Result<bool> {
            Ok(false)
        }
    }

    // ------------------------------------------------------------------
    // Helpers (port of watchCard / waitForStatus / watchCrashingCard)
    // ------------------------------------------------------------------

    fn test_store(dir: &tempfile::TempDir) -> Arc<Store> {
        crate::store::open_store(dir.path().join("cards.json")).unwrap()
    }

    fn starting_card(id: &str) -> Card {
        Card {
            id: id.into(),
            title: "Task".into(),
            column: "dev".into(),
            status: CardStatus::starting(),
            ..Default::default()
        }
    }

    fn ev(ty: &str) -> Event {
        Event {
            ty: ty.into(),
            ..Default::default()
        }
    }

    fn stopped_normal(seq: u64) -> Event {
        Event {
            ty: EVENT_STREAM_STOPPED.into(),
            reason: REASON_NORMAL.into(),
            seq,
            ..Default::default()
        }
    }

    /// Spins up a controller whose client replays the given events for a
    /// fresh card, and returns the store to observe the mirrored state.
    async fn watch_card(
        snap: Snapshot,
        events: Vec<Event>,
    ) -> (Arc<Store>, Arc<Controller>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir);
        store.insert_card(&starting_card("c1")).unwrap();

        let c = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::new(FakeSessions),
            Arc::new(|| {}),
        );
        c.set_client_factory(move |_, _| Arc::new(FakeClient {
            snap: snap.clone(),
            events: events.clone(),
        }));
        let card = store.get_card("c1").unwrap();
        c.start(&card);
        (store, c, dir)
    }

    async fn wait_for_status(store: &Store, want: CardStatus) {
        // Go's waitForStatus: assert.Eventually, 10s / 10ms.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if store
                .get_card("c1")
                .is_ok_and(|c| c.status == want)
            {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected status {:?}",
                want
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Go's `assert.Never`: the status must not leave `expected` during the
    /// window.
    async fn assert_status_never_changes(
        store: &Store,
        expected: &CardStatus,
        window: Duration,
    ) {
        // Go: 300ms / 10ms.
        let end = tokio::time::Instant::now() + window;
        while tokio::time::Instant::now() < end {
            let card = store.get_card("c1").unwrap();
            assert_eq!(&card.status, expected, "card left {expected:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Spins up a watcher for a card whose agent never answers and whose
    /// tmux pane is dead, simulating a startup crash.
    async fn watch_crashing_card(
        sessions: Arc<CrashingSessions>,
    ) -> (Arc<Store>, Arc<Controller>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir);
        store
            .insert_card(&Card {
                id: "c1".into(),
                column: "dev".into(),
                status: CardStatus::starting(),
                session: "s".into(),
                worktree: dir.path().display().to_string(),
                ..Default::default()
            })
            .unwrap();

        let c = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::clone(&sessions) as Arc<dyn SessionManager>,
            Arc::new(|| {}),
        );
        c.set_client_factory(|_, _| Arc::new(DownClient));
        let card = store.get_card("c1").unwrap();
        c.start(&card);
        (store, c, dir)
    }

    // ------------------------------------------------------------------
    // Tests (1:1 with controller_test.go)
    // ------------------------------------------------------------------

    #[tokio::test(start_paused = true)]
    async fn controller_running_then_waiting() {
        let (store, c, _dir) = watch_card(
            Snapshot::default(),
            vec![
                ev(EVENT_USER_MESSAGE),
                ev(EVENT_STREAM_STARTED),
                stopped_normal(0),
            ],
        )
        .await;
        wait_for_status(&store, CardStatus::waiting()).await;
        c.stop("c1").await;
    }

    #[tokio::test(start_paused = true)]
    async fn controller_expected_turn_skips_ready_flash() {
        // A fresh card launches with an initial prompt: the control plane
        // answers before the first event, but the card must not flash
        // "ready" before its first turn (starting → running → ready).
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir);
        store.insert_card(&starting_card("c1")).unwrap();

        let c = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::new(FakeSessions),
            Arc::new(|| {}),
        );
        c.set_client_factory(|_, _| Arc::new(FakeClient::default()));
        let card = store.get_card("c1").unwrap();
        c.expect_turn("c1");
        c.start(&card);

        // With no events yet, the card stays "starting" instead of "ready".
        assert_status_never_changes(&store, &CardStatus::starting(), Duration::from_millis(300))
            .await;
        c.stop("c1").await;
    }

    #[tokio::test(start_paused = true)]
    async fn controller_expected_turn_runs_then_waits() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir);
        store.insert_card(&starting_card("c1")).unwrap();

        let c = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::new(FakeSessions),
            Arc::new(|| {}),
        );
        c.set_client_factory(|_, _| {
            Arc::new(FakeClient {
                events: vec![
                    ev(EVENT_USER_MESSAGE),
                    ev(EVENT_STREAM_STARTED),
                    stopped_normal(0),
                ],
                ..Default::default()
            })
        });
        let card = store.get_card("c1").unwrap();
        c.expect_turn("c1");
        c.start(&card);

        // The first turn runs and completes: only then is the card ready.
        wait_for_status(&store, CardStatus::waiting()).await;
        assert!(
            !c.turn_expected("c1"),
            "expectation should be cleared by the first turn"
        );
        c.stop("c1").await;
    }

    #[tokio::test(start_paused = true)]
    async fn controller_stays_running_with_nested_streams() {
        let (store, c, _dir) = watch_card(
            Snapshot::default(),
            vec![
                ev(EVENT_STREAM_STARTED),
                ev(EVENT_STREAM_STARTED), // sub-agent
                stopped_normal(0),
            ],
        )
        .await;
        // The outer stream is still open: the card stays running.
        wait_for_status(&store, CardStatus::running()).await;
        c.stop("c1").await;
    }

    #[tokio::test(start_paused = true)]
    async fn controller_error_is_sticky() {
        let (store, c, _dir) = watch_card(
            Snapshot::default(),
            vec![
                ev(EVENT_STREAM_STARTED),
                ev(EVENT_ERROR),
                Event {
                    ty: EVENT_STREAM_STOPPED.into(),
                    reason: "error".into(),
                    ..Default::default()
                },
            ],
        )
        .await;
        wait_for_status(&store, CardStatus::error()).await;
        c.stop("c1").await;
    }

    #[tokio::test(start_paused = true)]
    async fn controller_normal_stop_clears_sub_agent_error() {
        // A sub-agent error the parent recovered from: the outermost stop's
        // "normal" reason is authoritative.
        let (store, c, _dir) = watch_card(
            Snapshot::default(),
            vec![
                ev(EVENT_STREAM_STARTED),
                ev(EVENT_ERROR),
                stopped_normal(0),
            ],
        )
        .await;
        wait_for_status(&store, CardStatus::waiting()).await;
        c.stop("c1").await;
    }

    #[tokio::test(start_paused = true)]
    async fn controller_pause() {
        let (store, c, _dir) = watch_card(
            Snapshot::default(),
            vec![ev(EVENT_STREAM_STARTED), ev(EVENT_RUNTIME_PAUSED)],
        )
        .await;
        wait_for_status(&store, CardStatus::paused()).await;
        c.stop("c1").await;
    }

    #[tokio::test(start_paused = true)]
    async fn controller_replay_applies_final_status_only() {
        // Replayed history contains a long-resolved error: only the state at
        // the snapshot's seq lands in the store.
        let (store, c, _dir) = watch_card(
            Snapshot {
                last_event_seq: 3,
                ..Default::default()
            },
            vec![
                Event {
                    ty: EVENT_STREAM_STARTED.into(),
                    seq: 1,
                    ..Default::default()
                },
                Event {
                    ty: EVENT_ERROR.into(),
                    seq: 2,
                    ..Default::default()
                },
                stopped_normal(3),
            ],
        )
        .await;
        wait_for_status(&store, CardStatus::waiting()).await;
        c.stop("c1").await;
    }

    #[tokio::test(start_paused = true)]
    async fn controller_title_from_snapshot() {
        let (store, c, _dir) = watch_card(
            Snapshot {
                title: "Real title".into(),
                ..Default::default()
            },
            vec![],
        )
        .await;
        // Wait for the title to land (Go: synctest.Wait + assert).
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if store
                .get_card("c1")
                .is_ok_and(|card| card.title == "Real title")
            {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "title never landed");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        c.stop("c1").await;
    }

    #[tokio::test]
    async fn relaunch_aborts_for_deleted_card() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir);
        let sessions = Arc::new(RecordingSessions::default());
        let c = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::clone(&sessions) as Arc<dyn SessionManager>,
            Arc::new(|| {}),
        );

        let err = c
            .relaunch(
                &Card {
                    id: "gone".into(),
                    session: "s".into(),
                    ..Default::default()
                },
                "prompt",
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                err.downcast_ref::<BoardError>(),
                Some(BoardError::CardNotFound(_))
            ),
            "{err:#}"
        );
        assert_eq!(sessions.new_sessions.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn relaunch_skips_resurrected_session() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir);
        store
            .insert_card(&Card {
                id: "c1".into(),
                session: "s".into(),
                ..Default::default()
            })
            .unwrap();
        let sessions = Arc::new(RecordingSessions {
            alive: true,
            ..Default::default()
        });
        let c = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::clone(&sessions) as Arc<dyn SessionManager>,
            Arc::new(|| {}),
        );
        let card = store.get_card("c1").unwrap();

        // A plain resume backs off when the session is already alive again…
        c.relaunch(&card, "").await.unwrap();
        assert_eq!(sessions.new_sessions.load(Ordering::SeqCst), 0);

        // …but a prompt-bearing relaunch proceeds: its prompt must be
        // delivered.
        c.relaunch(&card, "do it").await.unwrap();
        assert_eq!(sessions.new_sessions.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn controller_stop_waits() {
        let (store, c, _dir) =
            watch_card(Snapshot::default(), vec![ev(EVENT_STREAM_STARTED)]).await;
        wait_for_status(&store, CardStatus::running()).await;

        c.stop("c1").await;
        // Stopping twice (or a never-watched card) is safe.
        c.stop("c1").await;
        c.stop("unknown").await;
    }

    #[tokio::test(start_paused = true)]
    async fn controller_startup_crash_loop_goes_red() {
        // The agent dies before its control plane ever answers, relaunch
        // after relaunch: the watcher must surface the failure instead of
        // silently relaunching forever with the card stuck "starting".
        let sessions = Arc::new(CrashingSessions::default());
        let (store, c, _dir) = watch_crashing_card(Arc::clone(&sessions)).await;
        wait_for_status(&store, CardStatus::error()).await;
        // Relaunches stop at the cap, preserving the dead pane's error output.
        assert_eq!(
            sessions.new_sessions.load(Ordering::SeqCst),
            MAX_LAUNCH_FAILURES - 1
        );
        // The relaunches themselves worked: the dead pane is the record, not
        // a launch error.
        assert!(c.launch_error("c1").is_none());
        c.stop("c1").await;
    }

    #[tokio::test(start_paused = true)]
    async fn controller_failed_relaunch_goes_red() {
        // The session cannot even be recreated (e.g. tmux new-session fails):
        // the card must go red, not stay "starting" forever, and the failure
        // must be recorded — there is no pane left to read it from.
        let sessions = Arc::new(CrashingSessions {
            new_err: Some("tmux: bad working directory".into()),
            ..Default::default()
        });
        let (store, c, _dir) = watch_crashing_card(Arc::clone(&sessions)).await;
        wait_for_status(&store, CardStatus::error()).await;
        let err = c.launch_error("c1").expect("launch error not recorded");
        assert!(err.contains("bad working directory"), "{err}");
        c.stop("c1").await;
    }

    #[tokio::test(start_paused = true)]
    async fn controller_crash_cap_tolerates_transient_failures() {
        // The agent dies fewer times than the cap before its control plane
        // answers: the card must recover, not go red.
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir);
        store
            .insert_card(&Card {
                id: "c1".into(),
                column: "dev".into(),
                status: CardStatus::starting(),
                session: "s".into(),
                worktree: dir.path().display().to_string(),
                ..Default::default()
            })
            .unwrap();

        let client = Arc::new(FlakyClient {
            failures: AtomicI32::new(MAX_LAUNCH_FAILURES - 1),
            healthy: FakeClient {
                events: vec![
                    ev(EVENT_USER_MESSAGE),
                    ev(EVENT_STREAM_STARTED),
                    stopped_normal(0),
                ],
                ..Default::default()
            },
        });
        let sessions = Arc::new(CrashingSessions::default());
        let c = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::clone(&sessions) as Arc<dyn SessionManager>,
            Arc::new(|| {}),
        );
        c.set_client_factory({
            let client = Arc::clone(&client);
            move |_, _| Arc::clone(&client) as Arc<dyn SessionClient>
        });
        let card = store.get_card("c1").unwrap();
        c.start(&card);

        wait_for_status(&store, CardStatus::waiting()).await;
        // The successful snapshot reset the count: a later death gets fresh
        // relaunch attempts instead of tripping the cap immediately.
        assert_eq!(
            c.launch_failed("c1"),
            1,
            "count should have been reset by the successful snapshot"
        );
        c.stop("c1").await;
    }

    #[tokio::test(start_paused = true)]
    async fn controller_exited_resume_failure_goes_red() {
        // The agent reports session_exited and the resume cannot recreate
        // the session: the failure must be surfaced.
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir);
        store
            .insert_card(&Card {
                id: "c1".into(),
                column: "dev".into(),
                status: CardStatus::starting(),
                session: "s".into(),
                worktree: dir.path().display().to_string(),
                ..Default::default()
            })
            .unwrap();

        let sessions = Arc::new(CrashingSessions {
            new_err: Some("tmux: server exited".into()),
            ..Default::default()
        });
        let c = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::clone(&sessions) as Arc<dyn SessionManager>,
            Arc::new(|| {}),
        );
        c.set_client_factory(|_, _| {
            Arc::new(FakeClient {
                events: vec![ev(EVENT_SESSION_EXITED)],
                ..Default::default()
            })
        });
        let card = store.get_card("c1").unwrap();
        c.start(&card);

        wait_for_status(&store, CardStatus::error()).await;
        c.stop("c1").await;
    }

    #[tokio::test]
    async fn relaunch_with_prompt_resets_crash_cap() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir);
        store
            .insert_card(&Card {
                id: "c1".into(),
                session: "s".into(),
                worktree: dir.path().display().to_string(),
                ..Default::default()
            })
            .unwrap();

        let c = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::new(CrashingSessions::default()) as Arc<dyn SessionManager>,
            Arc::new(|| {}),
        );
        for _ in 0..MAX_LAUNCH_FAILURES {
            c.launch_failed("c1");
        }
        let card = store.get_card("c1").unwrap();

        // A user-initiated (prompt-bearing) relaunch grants fresh attempts…
        c.relaunch(&card, "try again").await.unwrap();
        assert_eq!(c.launch_failed("c1"), 1, "cap should have been reset");

        // …but a background resume does not, or the cap could never trip.
        c.relaunch(&card, "").await.unwrap();
        assert_eq!(c.launch_failed("c1"), 2);
    }

    #[tokio::test]
    async fn relaunch_recreates_missing_worktree() {
        // The first launch died before docker-agent created the worktree:
        // relaunching from the (missing) worktree directory would fail, so
        // the relaunch goes back to the repository and recreates the
        // worktree.
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir);
        let repo = tempfile::tempdir().unwrap();
        let wt = repo.path().join("board-abc");
        store
            .insert_card(&Card {
                id: "c1".into(),
                session: "s".into(),
                repo_path: repo.path().display().to_string(),
                worktree: wt.display().to_string(),
                ..Default::default()
            })
            .unwrap();

        let sessions = Arc::new(ArgSessions::default());
        let c = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::clone(&sessions) as Arc<dyn SessionManager>,
            Arc::new(|| {}),
        );
        let card = store.get_card("c1").unwrap();

        c.relaunch(&card, "").await.unwrap();
        let launch = sessions.last.lock().unwrap().clone().unwrap();
        assert_eq!(launch.work_dir, repo.path().display().to_string());
        assert_eq!(launch.worktree_name, "board-abc");
        assert!(!launch.worktree_base.is_empty());
    }

    #[tokio::test]
    async fn relaunch_resumes_from_existing_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir);
        let wt = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        store
            .insert_card(&Card {
                id: "c1".into(),
                session: "s".into(),
                repo_path: repo.path().display().to_string(),
                worktree: wt.path().display().to_string(),
                ..Default::default()
            })
            .unwrap();

        let sessions = Arc::new(ArgSessions::default());
        let c = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::clone(&sessions) as Arc<dyn SessionManager>,
            Arc::new(|| {}),
        );
        let card = store.get_card("c1").unwrap();

        c.relaunch(&card, "").await.unwrap();
        let launch = sessions.last.lock().unwrap().clone().unwrap();
        assert_eq!(launch.work_dir, wt.path().display().to_string());
        assert!(launch.worktree_name.is_empty());
    }

    #[tokio::test]
    async fn teardown_forgets_controller_state() {
        // A sendPrompt relaunch runs outside the watcher, so stop cannot
        // wait for it: teardown must drop the per-card state it may have
        // re-added.
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir);
        store
            .insert_card(&Card {
                id: "c1".into(),
                session: "s".into(),
                worktree: dir.path().display().to_string(),
                ..Default::default()
            })
            .unwrap();

        let c = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::new(CrashingSessions {
                new_err: Some("boom".into()),
                ..Default::default()
            }) as Arc<dyn SessionManager>,
            Arc::new(|| {}),
        );
        let card = store.get_card("c1").unwrap();
        c.resume(&card).await;
        assert!(c.launch_error("c1").is_some());

        c.teardown(&card).await;
        assert!(c.launch_error("c1").is_none());
        assert_eq!(c.launch_failed("c1"), 1, "failure count should have been dropped");
    }

    #[test]
    fn startup_phase_milestones() {
        // The socket dir is per-user and process-global: use a unique
        // session id so parallel tests cannot collide.
        let session = format!("phase-{}", new_id());
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join("wt");
        let card = Card {
            agent_session: session.clone(),
            worktree: wt.display().to_string(),
            ..Default::default()
        };

        // Nothing on disk yet: the agent process is still booting.
        assert_eq!(startup_phase(&card), CardStatus::starting());

        // The worktree appeared: the agent is loading models and tools.
        std::fs::create_dir_all(&wt).unwrap();
        assert_eq!(startup_phase(&card), CardStatus::loading());

        // The control-plane socket is bound: the board is attaching.
        let socket = socket_path(&session);
        std::fs::write(&socket, []).unwrap();
        assert_eq!(startup_phase(&card), CardStatus::attaching());
        let _ = std::fs::remove_file(&socket);
    }

    #[tokio::test(start_paused = true)]
    async fn controller_startup_phase_progression() {
        // The watcher surfaces the startup milestones of a live agent whose
        // control plane has not answered yet, so a stuck launch shows how
        // far it got.
        let session = format!("progress-{}", new_id());
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir);
        let wt = dir.path().join("wt");
        store
            .insert_card(&Card {
                id: "c1".into(),
                column: "dev".into(),
                status: CardStatus::starting(),
                session: "s".into(),
                agent_session: session.clone(),
                worktree: wt.display().to_string(),
                ..Default::default()
            })
            .unwrap();

        // The pane is alive but the control plane never answers.
        let c = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::new(FakeSessions),
            Arc::new(|| {}),
        );
        c.set_client_factory(|_, _| Arc::new(DownClient));
        let card = store.get_card("c1").unwrap();
        c.start(&card);

        std::fs::create_dir_all(&wt).unwrap();
        wait_for_status(&store, CardStatus::loading()).await;

        let socket = socket_path(&session);
        std::fs::write(&socket, []).unwrap();
        wait_for_status(&store, CardStatus::attaching()).await;
        c.stop("c1").await;
        let _ = std::fs::remove_file(&socket);
    }

    #[tokio::test(start_paused = true)]
    async fn controller_no_downgrade_to_startup_phase() {
        // A card mid-turn is not demoted to a startup phase when its control
        // plane is transiently unreachable while the pane is still alive.
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir);
        store
            .insert_card(&Card {
                id: "c1".into(),
                column: "dev".into(),
                status: CardStatus::running(),
                session: "s".into(),
                worktree: dir.path().display().to_string(),
                ..Default::default()
            })
            .unwrap();

        let c = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::new(FakeSessions),
            Arc::new(|| {}),
        );
        c.set_client_factory(|_, _| Arc::new(DownClient));
        let card = store.get_card("c1").unwrap();
        c.start(&card);

        assert_status_never_changes(&store, &CardStatus::running(), Duration::from_millis(300))
            .await;
        c.stop("c1").await;
    }
}