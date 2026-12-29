//! Port of docker-agent `pkg/acp`'s prompt/turn layer:
//! - `agent.go:184-306` — the session turn machinery (`beginTurn`,
//!   `reserveTurnLocked`, `admitTurn`, `clearTurn`) and the steering
//!   plumbing the turn calls (`startSteering`, `queueHeldSteers`,
//!   `settleSteering` via steering.go).
//! - `agent.go:773-1122` — `Prompt`, `promptSession`, `turnStartResponse`,
//!   `promptInput`, `runTurn`, `sendUpdate`, `runAgent`,
//!   `handleToolCallConfirmation`, `handleMaxIterationsReached`.
//! - `commands.go:50-65` — `emitAvailableCommands` (the `availableCommands`
//!   update every `runAgent` emits first) and `refreshCommands` (the
//!   NewSession/LoadSession/AgentInfo re-emission).
//! - `commands.go:175-184` — `emitUsage`.
//! - `content.go:95-115` — the `Agent` methods backing `buildUserMessage`'s
//!   resource reads ([`ResourceLinkClient`]).
//!
//! Staged (docs/port/acp.md): `dispatchCommand` (commands.go — the slash
//! path of `promptInput`) and `refreshConfiguration` (configuration.go).
//! `Agent.Steer` and `runSteeredTurn` live in steering.rs.
//!
//! Deviations:
//! - Go's `Session.mu` covers all session state; the Rust port splits state
//!   across typed fields and a dedicated `turn_lock` mutex serializes the
//!   turn machinery's critical sections (reserve/admit/clear). Lock order
//!   is always `turn_lock` → `steering`; the steering-only paths take
//!   `steering` alone.
//! - Go's `context.WithCancel` turn context is [`Context::child`]; its
//!   public `cancel` token is the `s.cancel` handle [`Cancel`] cancels.
//!   Go's `withSessionID`/`terminalOwnerKey` context values are unported
//!   (terminals are out of this chunk's scope).
//! - Go's channel-based `turns` semaphore is a `tokio::sync::Semaphore`;
//!   `admitTurn`'s `select!` races the turn's cancellation against permit
//!   acquisition like Go's `select` (tokio's acquire is cancellation-safe).
//! - Go's `activeTurn.finish` runs via `defer` (LIFO: settleSteering
//!   before finish). Rust's [`ActiveTurn`] clears on `Drop` at scope exit —
//!   after [`Session::settle_steering`] — observationally equivalent while
//!   the settled follow-up turn arm is staged.
//! - [`ToolCallTracker::interrupt`] takes every entry up front, so a
//!   retained result completing through the emptied tracker gets the
//!   untracked START shape; Go's in-place delete keeps the UPDATE shape
//!   (tool_lifecycle.rs module docs).
//! - Go's `a.conn` nil dereference in `sendUpdate` becomes an internal
//!   error; production always wires the connection before serving.
//! - The tracker's `report`/`complete` error strings (a port of
//!   tool_lifecycle.go's plain errors) map to internal errors (-32603)
//!   through [`wire_error`], like Go's dispatch mapping plain errors.
//! - Go's `context.Canceled` surfaces map to
//!   [`RequestError::request_cancelled`] (-32800), the SDK's cancelled
//!   shape (the crate carries no deadline information on tokens).
//! - Go's `buildUserMessage` leaves `MessageID` empty and `runTurn` stamps
//!   the uuid; the Rust [`build_user_message`] stamps it up front via
//!   `session::Message::user`, so `runTurn` only gates `AddMessage` on the
//!   content emptiness like Go.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::tools::{Tool, ToolCall};
use ruagent_core::Context;
use ruagent_runtime::runtime::event::{Event, Usage};
use ruagent_runtime::runtime::{QueuedMessage, ResumeRequest};
use ruagent_runtime::session::{Message as SessionMessage, TitleOrder, TitleSource};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::agent::{default_working_dir, path_roots, workspace_snapshot, Agent, Session};
use crate::commands::available_commands;
use crate::content::{build_user_message, ResourceLinkClient};
use crate::filesystem::resolve_path_in_roots;
use crate::message_ids::{with_message_id, LiveMessages};
use crate::outcome::{session_not_found, PromptOutcome};
use crate::sdk::agent::AgentSideConnection;
use crate::sdk::errors::RequestError;
use crate::sdk::helpers::{
    start_tool_call, text_block, tool_content, update_agent_message_text,
    update_agent_thought_text, update_tool_call, with_start_content, with_start_kind,
    with_start_raw_output, with_start_status, with_update_content, with_update_kind,
    with_update_locations, with_update_raw_input, with_update_status, with_update_title,
    ToolCallStartOpt, ToolCallUpdateOpt,
};
use crate::sdk::types_gen::{
    ContentBlock, Cost, PermissionOption, PermissionOptionKind, PromptResponse,
    ReadTextFileRequest, RequestPermissionOutcome, RequestPermissionRequest,
    SessionAvailableCommandsUpdate, SessionNotification, SessionSessionInfoUpdate,
    SessionToolCallUpdate, SessionUpdate, SessionUpdateToolCall, SessionUsageUpdate, StopReason,
    ToolCallId, ToolCallStatus, ToolCallUpdate, ToolKind,
};
use crate::steering::FinishDecision;
use crate::tool_lifecycle::{
    InterruptAction, Report, ToolCallState, ToolCallTracker, INTERRUPTED_BEFORE_RESULT,
};
use crate::tool_name::tool_name_meta;
use crate::toolcall::{
    build_plan_update_from_todos, build_tool_call_complete, build_tool_call_start,
    build_tool_call_update, determine_tool_kind, is_todo_tool,
};

// ---------------------------------------------------------------------------
// Turn machinery (agent.go:184-306)
// ---------------------------------------------------------------------------

/// Go `turnReservation` (agent.go:180-186): a turn that owns a generation
/// but not yet the run token.
pub(crate) struct TurnReservation {
    /// Go `r.ctx`.
    pub(crate) ctx: Context,
    /// Go `r.cancel` — the token stored on `s.cancel`.
    pub(crate) cancel: CancellationToken,
    /// Go `r.generation`.
    pub(crate) generation: u64,
    /// Go `r.previous`: the preempted turn's canceler (reserve with
    /// `preempt` only).
    previous: Option<CancellationToken>,
}

/// Go `activeTurn` (agent.go:188-192): holds the run token (the semaphore
/// permit) until drop.
pub struct ActiveTurn {
    /// Go `turn.ctx`: the turn's lifetime.
    ctx: Context,
    /// Go `turn.generation`.
    generation: u64,
    /// The session the drop-time [`clear_turn`] runs against.
    session: Arc<Session>,
    /// The turn's cancellation token (the `Context::child` token).
    cancel: CancellationToken,
    /// Go `r.turns`' permit; dropped on [`ActiveTurn::drop`].
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl ActiveTurn {
    /// Go `turn.ctx`.
    pub fn context(&self) -> &Context {
        &self.ctx
    }

    /// Go `turn.generation`.
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

impl Drop for ActiveTurn {
    /// Go `finish` (agent.go:288-291): return the run token, then
    /// `clearTurn`. Deviation: Go's `defer turn.finish()` runs after the
    /// settleSteering defer in LIFO order (settle first, finish second);
    /// the Rust drop runs at scope exit, also after
    /// [`Session::settle_steering`].
    fn drop(&mut self) {
        clear_turn(&self.session, &self.cancel, self.generation);
    }
}

/// Errors of [`Session::begin_turn`]; Go's raw errors that
/// [`turn_start_response`] (agent.go:804-812) maps onto the wire.
#[derive(Debug)]
pub enum TurnReserveError {
    /// Go `errSessionClosed` (agent.go:104).
    SessionClosed,
    /// Go `ctx.Err()` (`context.Canceled` / `DeadlineExceeded`).
    Cancelled,
    /// Go `*acp.RequestError` (the loading guard, sticky `s.failed`).
    Request(RequestError),
}

/// Go `clearTurn` (agent.go:296-306): cancel the turn context; under
/// `s.mu`, drop `s.cancel` and end the steering state when this generation
/// is still current. `endSteeringLocked` (steering.go:221-233) probes
/// `CancelSteer` over the queued steers — the withdrawal side effect is
/// what runs here; the returned unread list is discarded by Go's
/// `reserveTurnLocked` call site as well (the follow-up turn arm is
/// staged).
pub(crate) fn clear_turn(session: &Session, cancel: &CancellationToken, generation: u64) {
    cancel.cancel();
    let _guard = session.turn_lock.lock().unwrap();
    if session.generation.load(Ordering::SeqCst) == generation {
        *session.turn_cancel.lock().unwrap() = None;
    }
    let mut steering = session.steering.lock().unwrap();
    if steering.turn() == generation {
        let mut probe = |msg: &QueuedMessage| {
            session
                .runtime
                .as_ref()
                .is_some_and(|rt| rt.cancel_steer(&msg.id))
        };
        steering.finish(generation, false, Some(&mut probe), || None);
    }
}

impl Session {
    /// Go `beginTurn` (agent.go:204-211): reserve under the session lock,
    /// then admit. The `Arc` receiver feeds [`ActiveTurn`]'s drop-time
    /// cleanup.
    pub async fn begin_turn(
        self: Arc<Self>,
        ctx: &Context,
    ) -> Result<ActiveTurn, TurnReserveError> {
        let reservation = self.reserve_turn(ctx, true)?;
        self.admit_turn(reservation).await
    }

    /// Go `reserveTurnLocked` (agent.go:216-241), run under `turn_lock`
    /// (Go's `s.mu`): makes the new turn steerable at once, so steers never
    /// fall between two turns. Without preempt it runs after the current
    /// turn instead of cancelling it.
    fn reserve_turn(
        &self,
        ctx: &Context,
        preempt: bool,
    ) -> Result<TurnReservation, TurnReserveError> {
        let _guard = self.turn_lock.lock().unwrap();
        self.reserve_turn_locked(ctx, preempt)
    }

    /// [`Session::reserve_turn`] with `turn_lock` already held.
    pub(crate) fn reserve_turn_locked(
        &self,
        ctx: &Context,
        preempt: bool,
    ) -> Result<TurnReservation, TurnReserveError> {
        let reservation = self.reserve_generation_locked(ctx, preempt)?;
        // Go: endSteeringLocked + steering.turn = generation. `start`
        // returns the queued steers whose CancelSteer withdrawal (Go's
        // endSteeringLocked probe) must hit the runtime queue.
        let dropped = {
            let mut steering = self.steering.lock().unwrap();
            steering.start(reservation.generation)
        };
        for msg in &dropped {
            if let Some(rt) = self.runtime.as_ref() {
                rt.cancel_steer(&msg.id);
            }
        }
        Ok(reservation)
    }

    /// The generation half of Go `reserveTurnLocked`: the guards, the new
    /// generation and its cancel token. [`Session::settle_steering`] adopts
    /// the generation inside the steering state it already holds.
    fn reserve_generation_locked(
        &self,
        ctx: &Context,
        preempt: bool,
    ) -> Result<TurnReservation, TurnReserveError> {
        if ctx.is_cancelled() {
            return Err(TurnReserveError::Cancelled);
        }
        if self.closed.load(Ordering::Acquire) {
            return Err(TurnReserveError::SessionClosed);
        }
        if self.loading.load(Ordering::Acquire) {
            return Err(TurnReserveError::Request(RequestError::invalid_request(
                Some(json!({"error": "session is loading; retry after load completes"})),
            )));
        }
        if let Some(err) = self.terminals.as_ref().and_then(|t| t.failure()) {
            return Err(TurnReserveError::Request(crate::agent::internal_error(
                &err,
            )));
        }
        if let Some(failed) = self.failed.lock().unwrap().clone() {
            return Err(TurnReserveError::Request(failed));
        }
        let turn_ctx = ctx.child();
        let previous = if preempt {
            self.turn_cancel.lock().unwrap().clone()
        } else {
            None
        };
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        *self.turn_cancel.lock().unwrap() = Some(turn_ctx.cancel.clone());
        let cancel = turn_ctx.cancel.clone();
        Ok(TurnReservation {
            ctx: turn_ctx,
            cancel,
            generation,
            previous,
        })
    }

    /// Go `admitTurn` (agent.go:243-286): cancel the preempted turn, race
    /// the turn's cancellation against the run token, re-check the state,
    /// and hand back the [`ActiveTurn`].
    pub(crate) async fn admit_turn(
        self: Arc<Self>,
        r: TurnReservation,
    ) -> Result<ActiveTurn, TurnReserveError> {
        if let Some(previous) = r.previous {
            previous.cancel();
        }
        enum Admitted {
            Cancelled,
            Permit(tokio::sync::OwnedSemaphorePermit),
        }
        let admitted = tokio::select! {
            _ = r.ctx.cancelled() => Admitted::Cancelled,
            acquired = self.turns.clone().acquire_owned() => match acquired {
                Ok(permit) => Admitted::Permit(permit),
                // The semaphore is never closed here (Go's turns channel
                // is likewise never closed).
                Err(_) => Admitted::Cancelled,
            },
        };
        let permit = match admitted {
            Admitted::Permit(permit) => permit,
            Admitted::Cancelled => {
                clear_turn(&self, &r.cancel, r.generation);
                if self.closed.load(Ordering::Acquire) {
                    return Err(TurnReserveError::SessionClosed);
                }
                return Err(TurnReserveError::Cancelled);
            }
        };
        let (closed, failed, current, cancelled) = {
            let _guard = self.turn_lock.lock().unwrap();
            (
                self.closed.load(Ordering::Acquire),
                self.failed.lock().unwrap().clone(),
                self.generation.load(Ordering::SeqCst) == r.generation,
                r.ctx.is_cancelled(),
            )
        };
        if closed || failed.is_some() || !current || cancelled {
            drop(permit);
            clear_turn(&self, &r.cancel, r.generation);
            if closed {
                return Err(TurnReserveError::SessionClosed);
            }
            if let Some(failed) = failed {
                return Err(TurnReserveError::Request(failed));
            }
            return Err(TurnReserveError::Cancelled);
        }
        let cancel = r.ctx.cancel.clone();
        Ok(ActiveTurn {
            ctx: r.ctx,
            generation: r.generation,
            session: Arc::clone(&self),
            cancel,
            _permit: permit,
        })
    }

    /// Go `startSteering` (steering.go:169-176): the turn's prompt reached
    /// history, so held steers queue behind it, where the runtime's
    /// steering hooks see them. Other generations are a no-op.
    fn start_steering(&self, ctx: &Context, generation: u64) {
        let mut steering = self.steering.lock().unwrap();
        steering.mark_live(generation);
        steering.drain(|msg| {
            self.runtime
                .as_ref()
                .is_some_and(|rt| rt.steer(ctx, msg).is_ok())
        });
    }

    /// Go `queueHeldSteers` (steering.go:178-182): the run read its steer
    /// queue, which may have room again.
    pub(crate) fn queue_held_steers(&self, ctx: &Context) {
        let mut steering = self.steering.lock().unwrap();
        steering.drain(|msg| {
            self.runtime
                .as_ref()
                .is_some_and(|rt| rt.steer(ctx, msg).is_ok())
        });
    }

    /// Go `(*Session).settleSteering` (steering.go:199-217): reserve a
    /// following turn for the steers a finished turn left unread — the
    /// first is its prompt, the rest wait for it to go live. The reserve
    /// runs under `turn_lock` in the same section as the withdrawal, so
    /// later steers join the new turn.
    fn settle_steering(
        &self,
        ctx: &Context,
        generation: u64,
        finished: bool,
    ) -> Option<(TurnReservation, QueuedMessage)> {
        let _guard = self.turn_lock.lock().unwrap();
        let closed = self.closed.load(Ordering::Acquire);
        let mut reservation = None;
        let decision = {
            let mut steering = self.steering.lock().unwrap();
            let mut probe = |msg: &QueuedMessage| {
                self.runtime
                    .as_ref()
                    .is_some_and(|rt| rt.cancel_steer(&msg.id))
            };
            steering.finish(
                generation,
                finished && !closed,
                Some(&mut probe),
                || match self.reserve_generation_locked(ctx, false) {
                    Ok(r) => {
                        let next = r.generation;
                        reservation = Some(r);
                        Some(next)
                    }
                    Err(err) => {
                        tracing::warn!(session_id = %self.id, ?err, "Steers dropped");
                        None
                    }
                },
            )
        };
        match decision {
            FinishDecision::StartNewTurn(prompt) => reservation.map(|r| (r, prompt)),
            FinishDecision::None => None,
        }
    }

    /// The session's wire working dir: [`workspace_snapshot`] with the
    /// live runtime session, guard released before any await.
    fn wire_working_dir(&self) -> String {
        let guard = self.shared_session.read().ok();
        let dirs = self.additional_dirs.lock().unwrap();
        workspace_snapshot(&self.working_dir, guard.as_deref(), &dirs).0
    }
}

// ---------------------------------------------------------------------------
// Prompt handler (agent.go:773-874)
// ---------------------------------------------------------------------------

impl Agent {
    /// Go `promptSession` (agent.go:790-801): the auth guard, then the
    /// session map.
    pub(crate) fn prompt_session(&self, sid: &str) -> Result<Arc<Session>, RequestError> {
        self.authentication_error_locked()?;
        self.get_session(sid).ok_or_else(|| session_not_found(sid))
    }

    /// Go `runTurn` (agent.go:832-858): run an admitted turn; its run's
    /// unread steers go to a following turn.
    pub(crate) async fn run_turn(
        &self,
        sess: Arc<Session>,
        turn: ActiveTurn,
        prompt: Vec<ContentBlock>,
    ) -> Result<PromptResponse, RequestError> {
        let ctx = turn.context().clone();
        // Go's promptInput (agent.go:817-827): commands first, then
        // buildUserMessage; runTurn's cancel check wins over both outcomes.
        let prompt = match self.dispatch_command(&ctx, &sess, prompt).await {
            Ok(crate::commands::Dispatch::Prompt(prompt)) => prompt,
            outcome => {
                let settle_ctx = ctx.without_cancel();
                if ctx.is_cancelled() {
                    sess.settle_steering(&settle_ctx, turn.generation(), false);
                    return Ok(prompt_response(StopReason::cancelled()));
                }
                if let Err(err) = outcome {
                    sess.settle_steering(&settle_ctx, turn.generation(), false);
                    return Err(err);
                }
                if let Some((next, prompt)) =
                    sess.settle_steering(&settle_ctx, turn.generation(), true)
                {
                    self.spawn_steered_turn(Arc::clone(&sess), next, prompt);
                }
                return Ok(prompt_response(StopReason::end_turn()));
            }
        };
        let user_msg = build_user_message(&ctx, &sess.id, &prompt, self).await;
        self.run_turn_message(sess, turn, user_msg).await
    }

    /// The body of Go `runTurn` after `input` produced the user message;
    /// `runSteeredTurn` enters here with the steer as the prompt.
    pub(crate) async fn run_turn_message(
        &self,
        sess: Arc<Session>,
        turn: ActiveTurn,
        user_msg: SessionMessage,
    ) -> Result<PromptResponse, RequestError> {
        let ctx = turn.context().clone();
        let settle_ctx = ctx.without_cancel();
        if ctx.is_cancelled() {
            sess.settle_steering(&settle_ctx, turn.generation(), false);
            return Ok(prompt_response(StopReason::cancelled()));
        }
        // Go agent.go:849-852: the emptiness check gates AddMessage; the
        // uuid MessageID is already stamped by build_user_message (module
        // docs deviation).
        if !user_msg.message.content.is_empty() || !user_msg.message.multi_content.is_empty() {
            sess.shared_session.write().unwrap().add_message(user_msg);
        }
        // Go agent.go:853: startSteering.
        sess.start_steering(&ctx, turn.generation());
        let run = self.run_agent(&ctx, &sess).await;
        // Go agent.go:854-856: the turn context's cancellation wins over
        // the run's error; the settleSteering/turn.finish defers
        // (agent.go:833-834) map onto the explicit settles below plus
        // ActiveTurn's drop.
        if ctx.is_cancelled() {
            sess.settle_steering(&settle_ctx, turn.generation(), false);
            return Ok(prompt_response(StopReason::cancelled()));
        }
        let stop_reason = match run {
            Ok(reason) => reason,
            Err(err) => {
                sess.settle_steering(&settle_ctx, turn.generation(), false);
                return Err(err);
            }
        };
        // Go's defer condition: `err == nil && resp.StopReason == end_turn`.
        let finished = stop_reason == StopReason::end_turn();
        if let Some((next, prompt)) = sess.settle_steering(&settle_ctx, turn.generation(), finished)
        {
            self.spawn_steered_turn(Arc::clone(&sess), next, prompt);
        }
        Ok(prompt_response(stop_reason))
    }

    /// Go `runAgent` (agent.go:876-1029): run a single agent loop and
    /// stream updates to the ACP client.
    async fn run_agent(&self, ctx: &Context, sess: &Session) -> Result<StopReason, RequestError> {
        // Go agent.go:882-886: the available-commands emission failure is
        // debug-logged, never fatal; then the configuration refresh.
        if let Err(err) = self.emit_available_commands(ctx, sess).await {
            tracing::debug!(%err, "ACP available commands emission failed");
        }
        self.refresh_configuration(ctx, sess).await;
        // Go runTurn's `withSessionID`: the ACP filesystem/terminal tools
        // find their session through the run context.
        let mut run_ctx = ctx
            .child()
            .with_value(crate::filesystem_toolset::AcpSessionId(sess.id.clone()));
        if let Some(terminals) = &sess.terminals {
            run_ctx = run_ctx.with_value(crate::terminal::TerminalOwner(Arc::clone(terminals)));
        }
        let Some(rt) = sess.runtime.as_ref() else {
            return Err(wire_error("session has no runtime"));
        };
        let mut events = rt.run_stream(&run_ctx, sess.shared_session.clone());
        let mut tracker = ToolCallTracker::new();
        let mut messages = LiveMessages::new();
        let mut outcome = PromptOutcome::new(&sess.id);
        let mut ret_err: Option<RequestError> = None;

        loop {
            let event = match events.recv().await {
                Some(event) => event,
                // Go's `range` ends when the channel closes.
                None => break,
            };
            // Go agent.go:912-914: record usage first.
            let usage = match &event {
                Event::TokenUsage { .. } => {
                    let guard = sess.shared_session.read().ok();
                    sess.usage
                        .lock()
                        .unwrap()
                        .record_usage(&event, guard.as_deref())
                }
                _ => None,
            };
            // Go agent.go:915-918: the cancel check runs on event receipt;
            // the drain below still retains this event's result.
            if ctx.is_cancelled() {
                tracker.retain_result(&event);
                ret_err = Some(cancel_error());
                break;
            }
            outcome.observe(&event);
            if let Err(err) = self
                .run_agent_event(
                    ctx,
                    sess,
                    &mut tracker,
                    &mut messages,
                    usage.as_ref(),
                    &event,
                )
                .await
            {
                ret_err = Some(err);
                break;
            }
        }
        // Go agent.go:1026-1028: after the range ends, ctx.Err() decides.
        if ret_err.is_none() && ctx.is_cancelled() {
            ret_err = Some(cancel_error());
        }
        // Teardown (Go agent.go:892-907): cancel the stream, drain while
        // retaining usage and results, then interrupt under the detached
        // 2s budget. Final tool updates must precede the prompt response.
        run_ctx.cancel.cancel();
        while let Some(event) = events.recv().await {
            let guard = sess.shared_session.read().ok();
            sess.usage
                .lock()
                .unwrap()
                .retain_usage(&event, guard.as_deref());
            tracker.retain_result(&event);
        }
        let cleanup_ctx = ctx.without_cancel();
        let update_err = match tokio::time::timeout(
            Duration::from_secs(2),
            self.interrupt_tools(&cleanup_ctx, sess, &mut tracker),
        )
        .await
        {
            Ok(result) => result.err(),
            Err(_) => Some(wire_error("context deadline exceeded")),
        };
        if !ctx.is_cancelled() {
            self.refresh_configuration(ctx, sess).await;
        }
        // Go agent.go:904-906: the error is overwritten only when the loop
        // left none and the turn context is still live.
        if ret_err.is_none() && !ctx.is_cancelled() {
            ret_err = update_err;
        }
        match ret_err {
            Some(err) => Err(err),
            None => outcome.result(),
        }
    }

    /// One event of Go's `runAgent` switch (agent.go:921-1024).
    async fn run_agent_event(
        &self,
        ctx: &Context,
        sess: &Session,
        tracker: &mut ToolCallTracker,
        messages: &mut LiveMessages,
        usage: Option<&Usage>,
        event: &Event,
    ) -> Result<(), RequestError> {
        match event {
            Event::AgentChoice {
                ctx: ectx,
                content,
                session_id,
                message_id,
            } => {
                let id = messages.id(session_id, &ectx.agent_name, message_id, "content");
                self.send_update(
                    ctx,
                    &sess.id,
                    with_message_id(update_agent_message_text(content.clone()), &id),
                )
                .await
            }
            Event::AgentChoiceReasoning {
                ctx: ectx,
                content,
                session_id,
                message_id,
            } => {
                let id = messages.id(session_id, &ectx.agent_name, message_id, "thought");
                self.send_update(
                    ctx,
                    &sess.id,
                    with_message_id(update_agent_thought_text(content.clone()), &id),
                )
                .await
            }
            Event::MessageAdded {
                ctx: ectx, session_id, ..
            } => {
                messages.finish(session_id, &ectx.agent_name);
                Ok(())
            }
            Event::UserMessage { .. } => {
                // The run read its steer queue, which may have room again.
                sess.queue_held_steers(ctx);
                Ok(())
            }
            Event::ToolCallConfirmation {
                ctx: ectx,
                tool_call,
                tool_definition,
                ..
            } => {
                // Go agent.go:939-948: report as Pending, then the
                // permission round-trip; the rejection flag rides on the
                // tracked state.
                let working_dir = sess.wire_working_dir();
                let state = self
                    .report_tool_call(
                        ctx,
                        sess,
                        tracker,
                        &ectx.agent_name,
                        tool_call,
                        tool_definition,
                        &ToolCallStatus::pending(),
                        &working_dir,
                    )
                    .await?;
                let rejected = self
                    .handle_tool_call_confirmation(
                        ctx,
                        sess,
                        tool_call,
                        tool_definition,
                        state.id.clone(),
                    )
                    .await;
                // Go agent.go:944-947: `state.rejected = rejected` runs
                // before the error check; the error paths reject false.
                let rejected = match rejected {
                    Ok(rejected) => rejected,
                    Err(err) => {
                        tracker.mark_rejected(&ectx.agent_name, &tool_call.id, false);
                        return Err(err);
                    }
                };
                tracker.mark_rejected(&ectx.agent_name, &tool_call.id, rejected);
                Ok(())
            }
            Event::ToolCall {
                ctx: ectx,
                tool_call,
                tool_definition,
            } => {
                let working_dir = sess.wire_working_dir();
                self.report_tool_call(
                    ctx,
                    sess,
                    tracker,
                    &ectx.agent_name,
                    tool_call,
                    tool_definition,
                    &ToolCallStatus::in_progress(),
                    &working_dir,
                )
                .await?;
                Ok(())
            }
            Event::ToolCallResponse {
                tool_definition, result, ..
            } => {
                self.complete_tool_call(ctx, sess, tracker, event).await?;
                // Go agent.go:957-966: todo plan updates ride the response.
                if is_todo_tool(&tool_definition.name) {
                    if let Some(meta) = result.as_ref().and_then(|result| result.meta.as_ref()) {
                        if let Some(plan) = build_plan_update_from_todos(meta) {
                            self.send_update(ctx, &sess.id, plan).await?;
                        }
                    }
                }
                Ok(())
            }
            Event::Error { error, .. } => self
                .send_update(
                    ctx,
                    &sess.id,
                    update_agent_message_text(format!("\n\nError: {error}\n")),
                )
                .await,
            Event::Warning { message, .. } => self
                .send_update(
                    ctx,
                    &sess.id,
                    update_agent_message_text(format!("\nWarning: {message}\n")),
                )
                .await,
            Event::SessionTitle {
                title, version, source, ..
            } => {
                if title.trim().is_empty() {
                    return Ok(());
                }
                {
                    let mut order = sess.title_order.lock().unwrap();
                    // Go: seed the order from the runtime session's title
                    // state once, then accept monotonic updates.
                    if *order == TitleOrder::default() {
                        if let Ok(guard) = sess.shared_session.read() {
                            let st = guard.title_state();
                            if !st.title.is_empty() {
                                *order = TitleOrder {
                                    version: st.version,
                                    source: st.source,
                                    title: st.title,
                                };
                            }
                        }
                    }
                    if !order.accept(title, *version, TitleSource::parse(source)) {
                        return Ok(());
                    }
                }
                self.send_update(
                    ctx,
                    &sess.id,
                    SessionUpdate::SessionInfoUpdate(SessionSessionInfoUpdate {
                        meta: None,
                        session_update: "session_info_update".to_string(),
                        title: Some(title.clone()),
                        updated_at: None,
                    }),
                )
                .await
            }
            Event::AgentInfo { .. } => {
                // Go agent.go:1003-1004: the agent info changed, so the
                // available commands may have too — refreshCommands.
                self.refresh_commands(ctx, sess).await;
                Ok(())
            }
            Event::TokenUsage { .. } => match usage {
                Some(usage) => self.emit_usage(ctx, &sess.id, usage).await,
                None => Ok(()),
            },
            Event::ModelFallback {
                failed_model,
                fallback_model,
                reason,
                ..
            } => self
                .send_update(
                    ctx,
                    &sess.id,
                    update_agent_message_text(format!(
                        "\nModel {failed_model} failed, falling back to {fallback_model} ({reason})\n"
                    )),
                )
                .await,
            Event::MaxIterationsReached { max_iterations } => {
                self.handle_max_iterations_reached(ctx, sess, *max_iterations)
                    .await
            }
            // Go's switch has no arm for these (agent.go:921-1024).
            _ => Ok(()),
        }
    }

    /// Go `sendUpdate` (agent.go:862-874): stamp a uuid `MessageId` on the
    /// chunks that lack one, then notify the client. Go's `traceMeta(ctx,
    /// nil)` stays `None` (tracing pending). Crate-visible: the replay
    /// chunk's `sendReplayUpdate` (replay.go:325) sends through it.
    pub(crate) async fn send_update(
        &self,
        ctx: &Context,
        session_id: &str,
        update: SessionUpdate,
    ) -> Result<(), RequestError> {
        let missing_message_id = match &update {
            SessionUpdate::UserMessageChunk(chunk) => chunk.message_id.is_none(),
            SessionUpdate::AgentMessageChunk(chunk) => chunk.message_id.is_none(),
            SessionUpdate::AgentThoughtChunk(chunk) => chunk.message_id.is_none(),
            _ => false,
        };
        let update = if missing_message_id {
            with_message_id(update, &uuid::Uuid::new_v4().to_string())
        } else {
            update
        };
        let conn = self.connection()?;
        conn.session_update(
            ctx,
            SessionNotification {
                meta: crate::trace_context::trace_meta(ctx, None),
                session_id: session_id.to_string(),
                update,
            },
        )
        .await?;
        Ok(())
    }

    /// Go `emitUsage` (commands.go:175-184).
    pub(crate) async fn emit_usage(
        &self,
        ctx: &Context,
        sid: &str,
        usage: &Usage,
    ) -> Result<(), RequestError> {
        if usage.context_limit <= 0 {
            return Ok(());
        }
        let update = SessionUsageUpdate {
            meta: None,
            cost: (usage.cost > 0.0).then(|| Cost {
                amount: usage.cost,
                currency: "USD".to_string(),
            }),
            session_update: "usage_update".to_string(),
            size: usage.context_limit,
            used: usage.context_length,
        };
        self.send_update(ctx, sid, SessionUpdate::UsageUpdate(update))
            .await
    }

    /// Go `emitAvailableCommands` (commands.go:50-59): under `s.commandMu`,
    /// sends the session's `available_commands_update`. A missing
    /// connection or runtime is a silent no-op (Go's `a.conn == nil ||
    /// s.rt == nil` check); the dead-`Weak` connection counts as missing,
    /// like Go's nil. Go's `availableCommands(ctx, rt)` reads
    /// `rt.CurrentAgentInfo(ctx).Commands` — here the pure
    /// [`available_commands`] helper takes the map directly. Crate-visible:
    /// the replay chunk's `replayLoadedSession` (replay.go:57) emits it.
    pub(crate) async fn emit_available_commands(
        &self,
        ctx: &Context,
        sess: &Session,
    ) -> Result<(), RequestError> {
        let has_conn = self
            .conn
            .lock()
            .unwrap()
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some();
        if !has_conn {
            return Ok(());
        }
        let Some(rt) = sess.runtime.as_ref() else {
            return Ok(());
        };
        let _guard = sess.command_lock.lock().await;
        let info = rt.current_agent_info(ctx);
        let update = SessionAvailableCommandsUpdate {
            meta: None,
            available_commands: available_commands(&info.commands.0),
            session_update: "available_commands_update".to_string(),
        };
        self.send_update(
            ctx,
            &sess.id,
            SessionUpdate::AvailableCommandsUpdate(update),
        )
        .await
    }

    /// Go `refreshCommands` (commands.go:61-65): re-emit the available
    /// commands after a session event (NewSession, LoadSession, the
    /// `AgentInfo` run event), logging the failure — never fatal.
    pub(crate) async fn refresh_commands(&self, ctx: &Context, sess: &Session) {
        if let Err(err) = self.emit_available_commands(ctx, sess).await {
            tracing::debug!(%err, "Failed to emit available commands");
        }
    }

    /// Go `supportsClientReadTextFile` (content.go:95-97):
    /// `a.clientFS.ReadTextFile && a.conn != nil`.
    pub(crate) fn supports_client_read(&self) -> bool {
        self.client_fs.lock().unwrap().read_text_file && self.connection_opt().is_some()
    }

    /// Go `supportsClientWriteTextFile`: `a.clientFS.WriteTextFile && a.conn != nil`.
    pub(crate) fn supports_client_write(&self) -> bool {
        self.client_fs.lock().unwrap().write_text_file && self.connection_opt().is_some()
    }

    /// Go's `a.conn == nil` probe: the live connection, if any.
    pub(crate) fn connection_opt(&self) -> Option<Arc<AgentSideConnection>> {
        self.conn.lock().unwrap().as_ref().and_then(Weak::upgrade)
    }

    /// Go `a.conn` under `a.mu`: the production wiring always sets it
    /// (`SetAgentConnection` before serving); Go's nil dereference becomes
    /// an internal error. The field is a `Weak` back-reference (cycle
    /// break), so a dead connection upgrades to the same error.
    fn connection(&self) -> Result<Arc<AgentSideConnection>, RequestError> {
        self.conn
            .lock()
            .unwrap()
            .as_ref()
            .and_then(Weak::upgrade)
            .ok_or_else(|| wire_error("connection not set"))
    }
}

// ---------------------------------------------------------------------------
// Tool wire layer (tool_lifecycle.go call sites + agent.go:1032-1122)
// ---------------------------------------------------------------------------

impl Agent {
    /// The production wire layer of Go's `report` (tool_lifecycle.go:31-66,
    /// and the agent.go:939-951 call sites): the tracker decides the wire
    /// shape, this sends it and commits the state. Go's signature carries
    /// the same parameters.
    #[allow(clippy::too_many_arguments)]
    async fn report_tool_call(
        &self,
        ctx: &Context,
        sess: &Session,
        tracker: &mut ToolCallTracker,
        agent_name: &str,
        call: &ToolCall,
        definition: &Tool,
        status: &ToolCallStatus,
        working_dir: &str,
    ) -> Result<ToolCallState, RequestError> {
        let report = tracker
            .report(agent_name, &call.id, &call.function.name, status)
            .map_err(wire_error)?;
        let (state, is_update) = match report {
            // Go returns before the ID rewrite and any wire activity
            // (tool_lifecycle.go:37-40).
            Report::ReuseRejected(state) => return Ok(state),
            Report::Update(state) => (state, true),
            Report::Start(state) => (state, false),
        };
        let mut wire_call = call.clone();
        wire_call.id = state.id.clone();
        let update = if is_update {
            // Go tool_lifecycle.go:50-56: rebuild via UpdateToolCall opts
            // from the buildToolCallUpdate fields.
            let fields = build_tool_call_update(&wire_call, definition, status, working_dir);
            let title = fields.title.expect("builder sets title");
            let kind = fields.kind.expect("builder sets kind");
            let mut opts: Vec<ToolCallUpdateOpt> = vec![
                Box::new(move |tu: &mut SessionToolCallUpdate| {
                    tu.meta = fields.meta.clone();
                }),
                with_update_title(title),
                with_update_kind(kind),
                with_update_status(status.clone()),
            ];
            // Go's WithUpdateRawInput(nil) leaves the field nil (omitted);
            // the Rust opt takes a Value, so it is applied only when set.
            if let Some(raw_input) = fields.raw_input {
                opts.push(with_update_raw_input(raw_input));
            }
            opts.push(with_update_locations(fields.locations));
            update_tool_call(state.id.clone(), opts)
        } else {
            // Go tool_lifecycle.go:57-60: start, then overwrite the status.
            let mut update = build_tool_call_start(&wire_call, definition, working_dir);
            if let SessionUpdate::ToolCall(tc) = &mut update {
                tc.status = status.clone();
            }
            update
        };
        self.send_update(ctx, &sess.id, update).await?;
        tracker.commit(agent_name, &call.id, state.clone());
        Ok(state)
    }

    /// Go `complete` (tool_lifecycle.go:68-103 + the agent.go:955 call
    /// site): the tracker removes the entry before the wire send ("never
    /// retry a terminal write: a writer error can mean partial
    /// delivery"); the send runs under the detached 2s budget.
    async fn complete_tool_call(
        &self,
        ctx: &Context,
        sess: &Session,
        tracker: &mut ToolCallTracker,
        event: &Event,
    ) -> Result<(), RequestError> {
        let (agent_name, tool_call_id, definition, response, result) = match event {
            Event::ToolCallResponse {
                ctx: ectx,
                tool_call_id,
                tool_definition,
                response,
                result,
                ..
            } => (
                ectx.agent_name.clone(),
                tool_call_id.clone(),
                tool_definition.clone(),
                response.clone(),
                result.clone(),
            ),
            _ => return Err(wire_error("expected a tool call response event")),
        };
        let complete = tracker
            .complete(
                &agent_name,
                &tool_call_id,
                &definition.name,
                &definition.annotations.title,
            )
            .map_err(wire_error)?;
        let fields = build_tool_call_complete(
            &complete.tool_call_id,
            &complete.tool_name,
            &response,
            result.as_ref(),
        );
        let update = match complete.start {
            None => fields,
            // Go tool_lifecycle.go:83-97: an untracked completion wraps the
            // built fields in a START with the fallback-chain title.
            Some(start) => {
                let SessionUpdate::ToolCallUpdate(tu) = &fields else {
                    unreachable!("build_tool_call_complete returns an update");
                };
                let status = tu.status.clone().unwrap_or_default();
                let content = tu.content.clone();
                let raw_output = tu.raw_output.clone();
                let tool_name = complete.tool_name.clone();
                let mut opts: Vec<ToolCallStartOpt> = vec![
                    Box::new(move |tc: &mut SessionUpdateToolCall| {
                        tc.meta = tool_name_meta(&tool_name);
                    }),
                    with_start_kind(determine_tool_kind(&definition.name, &definition)),
                    with_start_status(status),
                    with_start_content(content),
                ];
                if let Some(raw_output) = raw_output {
                    opts.push(with_start_raw_output(raw_output));
                }
                start_tool_call(complete.tool_call_id.clone(), start.title, opts)
            }
        };
        // Go: sendCtx = WithoutCancel(ctx) + 2s (tool_lifecycle.go:100-102).
        let send_ctx = ctx.without_cancel();
        match tokio::time::timeout(
            Duration::from_secs(2),
            self.send_update(&send_ctx, &sess.id, update),
        )
        .await
        {
            Ok(result) => result,
            Err(_) => Err(wire_error("context deadline exceeded")),
        }
    }

    /// Go `toolCalls.interrupt` (tool_lifecycle.go:113-132), executed
    /// through the production [`ToolCallTracker::interrupt`] action list
    /// (entries removed up front — the tool_lifecycle.rs module-docs
    /// deviation from Go's interleaved send+delete).
    async fn interrupt_tools(
        &self,
        ctx: &Context,
        sess: &Session,
        tracker: &mut ToolCallTracker,
    ) -> Result<(), RequestError> {
        for action in tracker.interrupt() {
            match action {
                InterruptAction::Complete(event) => {
                    self.complete_tool_call(ctx, sess, tracker, &event).await?;
                }
                InterruptAction::Fail { id, name } => {
                    let opts: Vec<ToolCallUpdateOpt> = vec![
                        Box::new(move |tu: &mut SessionToolCallUpdate| {
                            tu.meta = tool_name_meta(&name);
                        }),
                        with_update_status(ToolCallStatus::failed()),
                        with_update_content(vec![tool_content(text_block(
                            INTERRUPTED_BEFORE_RESULT,
                        ))]),
                    ];
                    let update = update_tool_call(id, opts);
                    self.send_update(ctx, &sess.id, update).await?;
                }
            }
        }
        Ok(())
    }

    /// Go `handleToolCallConfirmation` (agent.go:1032-1086): the
    /// permission round-trip for a confirmation; returns the rejection flag
    /// the caller stores on the tracked state (`state.rejected = rejected`,
    /// agent.go:945).
    async fn handle_tool_call_confirmation(
        &self,
        ctx: &Context,
        sess: &Session,
        call: &ToolCall,
        definition: &Tool,
        id: ToolCallId,
    ) -> Result<bool, RequestError> {
        let working_dir = sess.wire_working_dir();
        // Go agent.go:1035-1036: buildToolCallUpdate(e.ToolCall,
        // e.ToolDefinition, Pending, workingDir), then the tracker id.
        let mut tool_call_update =
            build_tool_call_update(call, definition, &ToolCallStatus::pending(), &working_dir);
        tool_call_update.tool_call_id = id;
        let conn = self.connection()?;
        let resp = conn
            .request_permission(
                ctx,
                RequestPermissionRequest {
                    // Go sets Meta: traceMeta(ctx, nil) — tracing pending.
                    meta: None,
                    options: vec![
                        PermissionOption {
                            meta: None,
                            kind: PermissionOptionKind::allow_once(),
                            name: "Allow this action".to_string(),
                            option_id: "allow".to_string(),
                        },
                        PermissionOption {
                            meta: None,
                            kind: PermissionOptionKind::allow_always(),
                            name: "Always allow this tool for this session".to_string(),
                            option_id: "allow-always".to_string(),
                        },
                        PermissionOption {
                            meta: None,
                            kind: PermissionOptionKind::reject_once(),
                            name: "Skip this action".to_string(),
                            option_id: "reject".to_string(),
                        },
                    ],
                    session_id: sess.id.clone(),
                    tool_call: tool_call_update,
                },
            )
            .await?;
        let rt = sess
            .runtime
            .as_ref()
            .ok_or_else(|| wire_error("session has no runtime"))?;
        match resp.outcome {
            // Go: Cancelled → Resume(Reject), rejected.
            RequestPermissionOutcome::Cancelled(_) => {
                rt.resume(ctx, ResumeRequest::reject(""));
                Ok(true)
            }
            // Go's `Selected == nil` error ("unexpected permission
            // outcome") is unrepresentable: the Rust enum always carries
            // one variant.
            RequestPermissionOutcome::Selected(selected) => match selected.option_id.as_str() {
                "allow" => {
                    rt.resume(ctx, ResumeRequest::approve());
                    Ok(false)
                }
                "allow-always" => {
                    rt.resume(ctx, ResumeRequest::approve_tool(call.function.name.clone()));
                    Ok(false)
                }
                "reject" => {
                    rt.resume(ctx, ResumeRequest::reject(""));
                    Ok(true)
                }
                other => Err(wire_error(format!("unexpected permission option: {other}"))),
            },
        }
    }

    /// Go `handleMaxIterationsReached` (agent.go:1088-1122): the
    /// continue/stop permission round-trip; anything but "continue" (or a
    /// cancellation) rejects the resume.
    async fn handle_max_iterations_reached(
        &self,
        ctx: &Context,
        sess: &Session,
        max_iterations: i32,
    ) -> Result<(), RequestError> {
        let title = format!("Maximum iterations ({max_iterations}) reached");
        let conn = self.connection()?;
        let resp = conn
            .request_permission(
                ctx,
                RequestPermissionRequest {
                    meta: None,
                    options: vec![
                        PermissionOption {
                            meta: None,
                            kind: PermissionOptionKind::allow_once(),
                            name: "Continue".to_string(),
                            option_id: "continue".to_string(),
                        },
                        PermissionOption {
                            meta: None,
                            kind: PermissionOptionKind::reject_once(),
                            name: "Stop".to_string(),
                            option_id: "stop".to_string(),
                        },
                    ],
                    session_id: sess.id.clone(),
                    tool_call: ToolCallUpdate {
                        meta: None,
                        content: Vec::new(),
                        kind: Some(ToolKind::execute()),
                        locations: Vec::new(),
                        raw_input: None,
                        raw_output: None,
                        status: Some(ToolCallStatus::pending()),
                        title: Some(title),
                        tool_call_id: "max_iterations".to_string(),
                    },
                },
            )
            .await?;
        let rt = sess
            .runtime
            .as_ref()
            .ok_or_else(|| wire_error("session has no runtime"))?;
        let continue_turn = match &resp.outcome {
            RequestPermissionOutcome::Cancelled(_) => false,
            RequestPermissionOutcome::Selected(selected) => selected.option_id == "continue",
        };
        if continue_turn {
            rt.resume(ctx, ResumeRequest::approve());
        } else {
            rt.resume(ctx, ResumeRequest::reject(""));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Resource-link client (content.go:95-115 Agent methods)
// ---------------------------------------------------------------------------

/// Go's `Agent` methods backing `buildUserMessage`'s resource reads:
/// `supportsClientReadTextFile`, `resolveSessionPath`, `ReadTextFile`.
#[async_trait]
impl ResourceLinkClient for Agent {
    /// Go `(a *Agent).supportsClientReadTextFile` (content.go:95-97):
    /// `a.clientFS.ReadTextFile && a.conn != nil`.
    fn supports_client_read_text_file(&self) -> bool {
        self.supports_client_read()
    }

    /// Go `(a *Agent).resolveSessionPath` (agent.go:1140-1160).
    fn resolve_session_path(&self, session_id: &str, user_path: &str) -> Result<String, String> {
        let sessions = self.sessions.lock().unwrap();
        let Some(acp_sess) = sessions.get(session_id) else {
            return Err(format!("session {session_id} not found"));
        };
        let guard = acp_sess.shared_session.read().ok();
        let dirs = acp_sess.additional_dirs.lock().unwrap();
        let (working_dir, roots) = path_roots(
            &acp_sess.working_dir,
            guard.as_deref(),
            &dirs,
            &default_working_dir(&self.run_config.working_dir),
        );
        let roots: Vec<&str> = roots.iter().map(String::as_str).collect();
        resolve_path_in_roots(user_path, &working_dir, &roots).map_err(|e| e.to_string())
    }

    /// Go `a.conn.ReadTextFile(ctx, ReadTextFileRequest{SessionId,
    /// Path: resolvedPath})` → `resp.Content` (content.go:107-115).
    async fn read_text_file(
        &self,
        ctx: &Context,
        session_id: &str,
        path: &str,
    ) -> Result<String, String> {
        let conn = self
            .conn
            .lock()
            .unwrap()
            .as_ref()
            .and_then(Weak::upgrade)
            .ok_or_else(|| "connection not set".to_string())?;
        let resp = conn
            .read_text_file(
                ctx,
                ReadTextFileRequest {
                    meta: None,
                    limit: None,
                    line: None,
                    path: path.to_string(),
                    session_id: session_id.to_string(),
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        Ok(resp.content)
    }
}

// ---------------------------------------------------------------------------
// Wire helpers
// ---------------------------------------------------------------------------

/// Go `turnStartResponse` (agent.go:804-812): the reservation error's wire
/// mapping — a closed session reads as not-found, a cancelled turn
/// answers `{StopReason: cancelled}` with no error.
pub fn turn_start_response(
    sid: &str,
    err: TurnReserveError,
) -> Result<PromptResponse, RequestError> {
    match err {
        TurnReserveError::SessionClosed => Err(session_not_found(sid)),
        TurnReserveError::Cancelled => Ok(prompt_response(StopReason::cancelled())),
        TurnReserveError::Request(err) => Err(err),
    }
}

/// Go's `acp.PromptResponse{StopReason: ...}` zero-value shape (agent.go's
/// returns never set the other fields).
fn prompt_response(stop_reason: StopReason) -> PromptResponse {
    PromptResponse {
        meta: None,
        stop_reason,
        usage: None,
        user_message_id: None,
    }
}

/// Go's plain errors (`errors.New`, tool_lifecycle.go) map to internal
/// errors through the Go SDK's `toReqErr`; mirror that shape.
fn wire_error(msg: impl Into<String>) -> RequestError {
    RequestError::internal_error(Some(json!({"error": msg.into()})))
}

/// Go's `context.Canceled` (the loop cancel check and the post-range
/// `ctx.Err()`): the SDK's `toReqErr` maps it to -32800. Crate-visible:
/// the load/reconnect chunk's cancellation answers take it (agent.go:646).
pub(crate) fn cancel_error() -> RequestError {
    RequestError::request_cancelled(Some(json!({"error": "context canceled"})))
}

#[cfg(test)]
#[path = "prompt_tests.rs"]
mod prompt_tests;
