//! Port of docker-agent `pkg/acp/steering.go` (pure request-parsing,
//! wire-types, and turn-steering state-machine logic).
//!
//! Steering extension, wire-compatible with claude-agent-acp: clients
//! discover it through initialize `_meta.steering.supported` and call
//! `_session/steering` to add a message to the running turn instead of
//! preempting it.
//!
//! The wire types, the request parser and the `turnSteering` transitions
//! are a plain state machine the acp `Session` embeds; `Agent.Steer`,
//! `Session.steer` and `runSteeredTurn` (bottom of this file) drive it under
//! `Session::turn_lock` (Go's `s.mu`). Go's `startACPRequest` span is not
//! ported (no tracing span layer in crates/acp).
//!
//! Deviations:
//! - Go calls `queueHeldLocked` inside `steer`/`startSteering` while holding
//!   the session lock; the port exposes [`TurnSteering::drain`] as a separate
//!   step the pending session layer calls immediately after `steer`/
//!   `mark_live` under the same lock — the state transitions are identical.
//! - Go's `steer` reserves the new turn itself (`reserveTurnLocked` sets
//!   `steering.turn` before returning `startedNewTurn`); the port splits
//!   that: [`SteerDecision::StartNewTurn`] leaves the state untouched and
//!   the caller adopts the reserved generation with [`TurnSteering::start`]
//!   in the same lock section. [`TurnSteering::finish`] keeps Go's combined
//!   settle-and-reserve shape through its `reserve_turn` seam, because Go
//!   repopulates `held` in the same critical section as the withdrawal.
//! - `serde_json` decode errors read differently from Go's `encoding/json`
//!   ones (same `-32602` code, same `{"error": ...}` data shape, different
//!   message text).
//! - `"prompt": null` decodes as a serde error in Rust; Go's unmarshal is a
//!   no-op on null and then rejects the empty prompt. Both reject with
//!   `-32602`, only the message differs.

use std::collections::HashMap;

use ruagent_runtime::runtime::QueuedMessage;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::sdk::errors::RequestError;
use crate::sdk::types_gen::{skip_if_none_or_empty_map, ContentBlock};

/// Go `steeringMethod` (steering.go:20).
pub const STEERING_METHOD: &str = "_session/steering";
/// Go `steeringCapabilityKey` (steering.go:21).
pub const STEERING_CAPABILITY_KEY: &str = "steering";
/// Go `idleBehaviorPromptRequired` (steering.go:23).
pub const IDLE_BEHAVIOR_PROMPT_REQUIRED: &str = "promptRequired";

/// Go `steerOutcome` (steering.go:26-32).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SteerOutcome {
    /// `steerInjected` — `"injected"`.
    Injected,
    /// `steerStartedNewTurn` — `"startedNewTurn"`.
    StartedNewTurn,
    /// `steerPromptRequired` — `"promptRequired"`.
    PromptRequired,
}

/// Go `steerRequest` (steering.go:34-38).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteerRequest {
    /// `#[serde(default)]` so a missing `sessionId` reaches the Go error
    /// message instead of a serde field error (Go unmarshal leaves `""`).
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub prompt: Vec<ContentBlock>,
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

/// Go `steerResponse` (steering.go:40-43); `reason` is `omitempty`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SteerResponse {
    pub outcome: SteerOutcome,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// Go `parseSteerRequest` (steering.go:58-80). The second element is the
/// idle-behavior string: `""` unless `_meta.steering.idleBehavior` was
/// present (Go's `idleBehavior` local); the pending `Agent.Steer` handler
/// passes `idle_behavior != IDLE_BEHAVIOR_PROMPT_REQUIRED` as `may_start`.
pub fn parse_steer_request(params: &[u8]) -> Result<(SteerRequest, String), RequestError> {
    let req: SteerRequest = serde_json::from_slice(params)
        .map_err(|err| RequestError::invalid_params(Some(json!({"error": err.to_string()}))))?;
    if req.session_id.is_empty() {
        return Err(invalid_params("steer params require a non-empty sessionId"));
    }
    if req.prompt.is_empty() {
        return Err(invalid_params(
            "steer params require a non-empty prompt array",
        ));
    }
    let mut idle_behavior = String::new();
    if let Some(steering) = req
        .meta
        .as_ref()
        .and_then(|meta| meta.get(STEERING_CAPABILITY_KEY))
        .and_then(Value::as_object)
    {
        if let Some(raw) = steering.get("idleBehavior") {
            // Go: `value, _ := raw.(string)` — a non-string reads as "".
            let value = raw.as_str().unwrap_or("");
            if value != IDLE_BEHAVIOR_PROMPT_REQUIRED {
                return Err(invalid_params("unsupported steering idleBehavior"));
            }
            idle_behavior = value.to_string();
        }
    }
    Ok((req, idle_behavior))
}

fn invalid_params(msg: &str) -> RequestError {
    RequestError::invalid_params(Some(json!({"error": msg})))
}

/// Go's `steer` outcome plus the reservation half of its return:
/// `(steerOutcome, *turnReservation, error)` (steering.go:146-165).
#[derive(Debug, Clone, PartialEq)]
pub enum SteerDecision {
    /// Go `steerInjected`: the message joins the steerable turn (pushed to
    /// `held`, then drained onto the runtime queue by the caller).
    Injected,
    /// Go `steerPromptRequired`: no steerable turn and the caller may not
    /// start one; the message is dropped and the response carries reason
    /// `"noRunningTurn"` (hard-coded in Go's `Steer`, steering.go:114).
    PromptRequired,
    /// Go `steerStartedNewTurn`: the caller reserves a turn (session-layer
    /// `reserveTurnLocked`) and adopts it with [`TurnSteering::start`] in
    /// the same lock section. The message becomes that turn's prompt and is
    /// returned here — it is never stored in the steering state.
    StartNewTurn(QueuedMessage),
}

/// Go's `settleSteering` return `(reservation, prompt)` (steering.go:199-217)
/// minus the reservation plumbing.
#[derive(Debug, Clone, PartialEq)]
pub enum FinishDecision {
    /// Go's `(nil, runtime.QueuedMessage{})`: no following turn; any unread
    /// steers were discarded by the turn's ending.
    None,
    /// Go's `(reservation, unread[0])`: the first unread steer is the
    /// following turn's prompt; the rest are already re-held for it and the
    /// new generation is already adopted — the caller must NOT call
    /// [`TurnSteering::start`] again (it would wipe `held`).
    StartNewTurn(QueuedMessage),
}

/// Go `turnSteering` (steering.go:46-56). In Go guarded by `Session.mu`;
/// here a plain struct — the future acp `Session` embeds it and serializes
/// access.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnSteering {
    /// `turn` is the generation accepting steers; 0 when none does.
    turn: u64,
    /// `live` is set once the turn's prompt is in history. It holds the run
    /// token then, so its run is the only reader of the runtime queue.
    live: bool,
    /// queued steers are on the runtime queue; held ones wait, in order, for
    /// the turn to go live or the queue to have room.
    queued: Vec<QueuedMessage>,
    held: Vec<QueuedMessage>,
}

impl TurnSteering {
    /// Go `turnSteering{}` zero value.
    pub fn new() -> Self {
        Self::default()
    }

    /// The generation accepting steers; 0 when none does.
    pub fn turn(&self) -> u64 {
        self.turn
    }

    /// Whether the turn's prompt is in history.
    pub fn live(&self) -> bool {
        self.live
    }

    /// Steers already on the runtime queue.
    pub fn queued(&self) -> &[QueuedMessage] {
        &self.queued
    }

    /// Steers waiting for the turn to go live or the queue to have room.
    pub fn held(&self) -> &[QueuedMessage] {
        &self.held
    }

    /// Go `reserveTurnLocked`'s steering tail (agent.go:242-243): discard
    /// any steering state and make `generation` the steerable turn. Returns
    /// the queued steers that were dropped — Go ignores `endSteeringLocked`'s
    /// return here, but its `CancelSteer` side effect withdraws exactly these
    /// from the runtime queue, which the pending session layer reproduces
    /// with them. Held steers never reached the runtime queue and are simply
    /// dropped (as in Go).
    pub fn start(&mut self, generation: u64) -> Vec<QueuedMessage> {
        let dropped = std::mem::take(&mut self.queued);
        *self = Self {
            turn: generation,
            ..Self::default()
        };
        dropped
    }

    /// Go `startSteering` (steering.go:169-176): the turn's prompt reached
    /// history, so held steers queue behind it. Other generations are a
    /// no-op. Go calls `queueHeldLocked` here; the caller follows up with
    /// [`TurnSteering::drain`] under the same lock.
    pub fn mark_live(&mut self, generation: u64) {
        if self.turn == generation {
            self.live = true;
        }
    }

    /// Go `steer` (steering.go:146-165) minus the `s.closed` check and the
    /// reservation (pending session layer). The injected branch pushes to
    /// `held`; Go drains immediately — the caller follows up with
    /// [`TurnSteering::drain`] under the same lock.
    pub fn steer(&mut self, msg: QueuedMessage, may_start: bool) -> SteerDecision {
        if self.turn != 0 {
            self.held.push(msg);
            return SteerDecision::Injected;
        }
        if !may_start {
            return SteerDecision::PromptRequired;
        }
        SteerDecision::StartNewTurn(msg)
    }

    /// Go `queueHeldLocked` (steering.go:186-195) — also the body of Go's
    /// `queueHeldSteers` lock wrapper (steering.go:178-182): move held steers
    /// to the runtime queue while the turn is live. `enqueue` mirrors
    /// `rt.Steer`; a `false` result (queue full or cancelled) stops the
    /// drain and leaves the message at the head of `held` for a later
    /// attempt, exactly like Go's early return.
    pub fn drain(&mut self, mut enqueue: impl FnMut(QueuedMessage) -> bool) {
        while self.live && !self.held.is_empty() {
            let msg = self.held.remove(0);
            if enqueue(msg.clone()) {
                self.queued.push(msg);
            } else {
                self.held.insert(0, msg);
                break;
            }
        }
    }

    /// Go `settleSteering` (steering.go:199-217) + `endSteeringLocked`
    /// (steering.go:221-233): hand the steers a finished turn's run left
    /// unread to a following turn; any other ending discards them.
    ///
    /// `cancel_steer` models Go's `runtime.PendingMessageCanceler.
    /// CancelSteer` probe over `queued` — which steers the finished turn's
    /// run left unread. Go skips the probe entirely when the runtime lacks
    /// the interface and those queued steers count as read; `None` models
    /// that case. `reserve_turn` models `reserveTurnLocked(ctx, false)`:
    /// the new generation on success, `None` on failure (Go logs "Steers
    /// dropped" and discards them). Go runs the reserve in the same lock
    /// section as the withdrawal so later steers join this turn — the
    /// closure runs here, before `held` is repopulated. Go's `s.closed`
    /// pre-check (steering.go:206) belongs to the pending session layer;
    /// a closed session fails `reserve_turn` instead.
    ///
    /// `cancel_steer` is `&mut dyn` (not `impl FnMut`) so `None` stays
    /// inferable at the call site.
    pub fn finish(
        &mut self,
        generation: u64,
        finished: bool,
        cancel_steer: Option<&mut dyn FnMut(&QueuedMessage) -> bool>,
        reserve_turn: impl FnOnce() -> Option<u64>,
    ) -> FinishDecision {
        if self.turn != generation {
            return FinishDecision::None;
        }
        // Go's `endSteeringLocked` always resets the state; without a
        // canceler the queued steers count as read and are dropped.
        let queued = std::mem::take(&mut self.queued);
        let mut unread: Vec<QueuedMessage> = Vec::new();
        if let Some(cancel) = cancel_steer {
            for msg in queued {
                // A cancelled turn still withdraws its steers.
                if cancel(&msg) {
                    unread.push(msg);
                }
            }
        }
        unread.extend(std::mem::take(&mut self.held));
        self.live = false;
        self.turn = 0;
        if !finished || unread.is_empty() {
            return FinishDecision::None;
        }
        match reserve_turn() {
            None => FinishDecision::None,
            Some(next) => {
                self.turn = next;
                self.held = unread[1..].to_vec();
                FinishDecision::StartNewTurn(unread[0].clone())
            }
        }
    }
}

#[cfg(test)]
#[path = "steering_tests.rs"]
mod steering_tests;

// ---------------------------------------------------------------------------
// Agent.Steer RPC + session wiring (steering.go:83-165)
// ---------------------------------------------------------------------------

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Weak};

use ruagent_core::Context;
use ruagent_runtime::session::Message as SessionMessage;

use crate::agent::{Agent, Session};
use crate::prompt::{clear_turn, TurnReservation, TurnReserveError};

impl Session {
    /// Go `(*Session).steer` (steering.go:146-165): add `msg` to the
    /// steerable turn, or else reserve a turn with `msg` as its prompt that
    /// waits for any finishing one — a steer never cancels work.
    pub(crate) fn steer(
        &self,
        ctx: &Context,
        msg: QueuedMessage,
        may_start: bool,
    ) -> Result<(SteerOutcome, Option<TurnReservation>), TurnReserveError> {
        let _guard = self.turn_lock.lock().unwrap();
        if self.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(TurnReserveError::SessionClosed);
        }
        let decision = self.steering.lock().unwrap().steer(msg, may_start);
        match decision {
            SteerDecision::Injected => {
                self.queue_held_steers(ctx);
                Ok((SteerOutcome::Injected, None))
            }
            SteerDecision::PromptRequired => Ok((SteerOutcome::PromptRequired, None)),
            SteerDecision::StartNewTurn(_) => {
                let reservation = self.reserve_turn_locked(ctx, false)?;
                Ok((SteerOutcome::StartedNewTurn, Some(reservation)))
            }
        }
    }
}

impl Agent {
    /// Go `(*Agent).Steer` (steering.go:83-121): handles `_session/steering`.
    /// The started turn's prompt is the steer itself; its outcome reaches
    /// the client only through session updates.
    pub(crate) async fn steer(
        &self,
        ctx: &Context,
        params: &[u8],
    ) -> Result<SteerResponse, RequestError> {
        let (req, idle_behavior) = parse_steer_request(params)?;
        tracing::debug!(session_id = %req.session_id, "ACP Steer called");
        let acp_sess = self.prompt_session(&req.session_id)?;
        if crate::commands::is_command(ctx, &acp_sess, &req.prompt) {
            return Err(invalid_params(
                "slash commands cannot be steered; send them with session/prompt",
            ));
        }
        // Resolved outside the session lock: it may read client files.
        let built =
            crate::content::build_user_message(ctx, &req.session_id, &req.prompt, self).await;
        let msg = QueuedMessage {
            id: uuid::Uuid::new_v4().to_string(),
            content: built.message.content,
            multi_content: built.message.multi_content,
            recall: false,
        };
        let may_start = idle_behavior != IDLE_BEHAVIOR_PROMPT_REQUIRED;
        let (outcome, reservation) =
            match acp_sess.steer(&ctx.without_cancel(), msg.clone(), may_start) {
                Ok(result) => result,
                Err(TurnReserveError::SessionClosed) => {
                    return Err(crate::outcome::session_not_found(&req.session_id));
                }
                Err(TurnReserveError::Cancelled) => {
                    return Err(RequestError::request_cancelled(None));
                }
                Err(TurnReserveError::Request(err)) => return Err(err),
            };
        if let Some(reservation) = reservation {
            self.spawn_steered_turn(acp_sess, reservation, msg);
        }
        let reason = if outcome == SteerOutcome::PromptRequired {
            "noRunningTurn".to_string()
        } else {
            String::new()
        };
        Ok(SteerResponse { outcome, reason })
    }

    /// Go `go a.runSteeredTurn(...)`. The future is boxed as `dyn Send`:
    /// a steered turn can settle into another steered turn, and the boxed
    /// type breaks that recursion.
    pub(crate) fn spawn_steered_turn(
        &self,
        sess: Arc<Session>,
        reservation: TurnReservation,
        prompt: QueuedMessage,
    ) {
        let Some(agent) = self.self_weak.get().and_then(Weak::upgrade) else {
            tracing::warn!(session_id = %sess.id, "Steered turn dropped: agent not connected");
            clear_turn(&sess, &reservation.cancel, reservation.generation);
            return;
        };
        let run: Pin<Box<dyn Future<Output = ()> + Send>> =
            Box::pin(async move { agent.run_steered_turn(sess, reservation, prompt).await });
        tokio::spawn(run);
    }

    /// Go `(*Agent).runSteeredTurn` (steering.go:126-140): run a turn no
    /// session/prompt waits for, with `prompt` as its prompt.
    async fn run_steered_turn(
        &self,
        sess: Arc<Session>,
        reservation: TurnReservation,
        prompt: QueuedMessage,
    ) {
        let turn = match Arc::clone(&sess).admit_turn(reservation).await {
            Ok(turn) => turn,
            Err(err) => {
                tracing::debug!(session_id = %sess.id, ?err, "Steered turn not admitted");
                return;
            }
        };
        let mut msg = SessionMessage::user(prompt.content);
        msg.message.multi_content = prompt.multi_content;
        let sid = sess.id.clone();
        if let Err(err) = self.run_turn_message(sess, turn, msg).await {
            tracing::error!(session_id = %sid, %err, "Steered turn failed");
        }
    }
}
