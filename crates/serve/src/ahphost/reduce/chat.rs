//! Chat reducer (Go `reducers.go`: `ApplyActionToChat` plus the tool-call,
//! active-turn and input-request helpers it uses).

use std::collections::{BTreeMap, HashMap, HashSet};

use super::helpers::{
    add_milliseconds_to_timestamp, and_not, with_status_flag, STATUS_ACTIVITY_MASK,
};
use super::ReduceOutcome;
use crate::ahphost::types::{
    ActiveTurn, BackgroundWork, ChatConfigState, ChatInputAnswer, ChatInputAnswerChangedAction,
    ChatInputCompletedAction, ChatInputRequest, ChatState, ChatToolCallAuthRequiredAction,
    ChatToolCallAuthResolvedAction, ChatToolCallCompleteAction, ChatToolCallConfirmedAction,
    ChatToolCallDeltaAction, ChatToolCallReadyAction, ChatToolCallResultConfirmedAction,
    ChatTurnStartedAction, ConfirmationOption, ErrorResponsePart, InputRequestResponsePart,
    JSONObject, PendingMessage, PendingMessageKind, ResponsePart, ResponsePartKind, SessionStatus,
    StateAction, StringOrMarkdown, ToolCallAuthRequiredState, ToolCallCancellationReason,
    ToolCallCancelledState, ToolCallCompletedState, ToolCallConfirmationReason,
    ToolCallContributor, ToolCallPendingConfirmationState, ToolCallPendingResultConfirmationState,
    ToolCallResponsePart, ToolCallRunningState, ToolCallState, ToolCallStatus,
    ToolCallStreamingState, ToolInput, ToolResultContent, Turn, TurnState,
};

// ─── Tool-call helpers ─────────────────────────────────────────────────

/// Go `toolCallCommon`: the fields shared by every concrete tool-call
/// variant.
#[derive(Default)]
struct ToolCallCommon {
    id: String,
    name: String,
    display_name: String,
    intention: Option<String>,
    tool_input: Option<ToolInput>,
    contributor: Option<ToolCallContributor>,
    meta: JSONObject,
}

macro_rules! common_of {
    ($v:expr, $tool_input:expr) => {
        ToolCallCommon {
            id: $v.tool_call_id.clone(),
            name: $v.tool_name.clone(),
            display_name: $v.display_name.clone(),
            intention: $v.intention.clone(),
            tool_input: $tool_input,
            contributor: $v.contributor.clone(),
            meta: $v.meta.clone(),
        }
    };
}

/// Go `toolCallMeta`.
fn tool_call_meta(tc: &ToolCallState) -> ToolCallCommon {
    match tc {
        ToolCallState::Streaming(v) => common_of!(v, None),
        ToolCallState::PendingConfirmation(v) => common_of!(v, v.tool_input.clone()),
        ToolCallState::Running(v) => common_of!(v, v.tool_input.clone()),
        ToolCallState::AuthRequired(v) => common_of!(v, v.tool_input.clone()),
        ToolCallState::PendingResultConfirmation(v) => common_of!(v, v.tool_input.clone()),
        ToolCallState::Completed(v) => common_of!(v, v.tool_input.clone()),
        ToolCallState::Cancelled(v) => common_of!(v, v.tool_input.clone()),
        ToolCallState::Unknown(_) => ToolCallCommon::default(),
    }
}

/// Go `toolCallInvocationMessage`: the invocation message of a non-terminal
/// variant.
fn tool_call_invocation_message(tc: &ToolCallState) -> StringOrMarkdown {
    match tc {
        ToolCallState::Streaming(v) => v.invocation_message.clone().unwrap_or_default(),
        ToolCallState::PendingConfirmation(v) => v.invocation_message.clone(),
        ToolCallState::Running(v) => v.invocation_message.clone(),
        ToolCallState::AuthRequired(v) => v.invocation_message.clone(),
        ToolCallState::PendingResultConfirmation(v) => v.invocation_message.clone(),
        _ => StringOrMarkdown::default(),
    }
}

/// Go `toolCallID`.
fn tool_call_id(tc: &ToolCallState) -> &str {
    match tc {
        ToolCallState::Streaming(v) => &v.tool_call_id,
        ToolCallState::PendingConfirmation(v) => &v.tool_call_id,
        ToolCallState::Running(v) => &v.tool_call_id,
        ToolCallState::AuthRequired(v) => &v.tool_call_id,
        ToolCallState::PendingResultConfirmation(v) => &v.tool_call_id,
        ToolCallState::Completed(v) => &v.tool_call_id,
        ToolCallState::Cancelled(v) => &v.tool_call_id,
        ToolCallState::Unknown(_) => "",
    }
}

/// Go `hasBlockingToolCall`: a tool call blocked on confirmation or MCP
/// authentication.
fn has_blocking_tool_call(state: &ChatState) -> bool {
    let Some(active) = &state.active_turn else {
        return false;
    };
    active.response_parts.iter().any(|part| {
        matches!(
            part,
            ResponsePart::ToolCall(ToolCallResponsePart {
                tool_call: ToolCallState::PendingConfirmation(_)
                    | ToolCallState::AuthRequired(_)
                    | ToolCallState::PendingResultConfirmation(_),
                ..
            })
        )
    })
}

/// Go `hasOpenInputRequest`.
fn has_open_input_request(state: &ChatState) -> bool {
    let Some(active) = &state.active_turn else {
        return false;
    };
    active
        .response_parts
        .iter()
        .any(|part| matches!(part, ResponsePart::InputRequest(input) if input.response.is_none()))
}

/// Go `hasResumableError`.
fn has_resumable_error(turn: &Turn) -> bool {
    matches!(
        turn.response_parts.last(),
        Some(ResponsePart::Error(ErrorResponsePart {
            resumable: Some(true),
            ..
        }))
    )
}

/// Go `summaryStatus`.
fn summary_status(state: &ChatState, terminal: Option<SessionStatus>) -> SessionStatus {
    let activity = if let Some(terminal) = terminal {
        terminal
    } else if has_open_input_request(state) || has_blocking_tool_call(state) {
        SessionStatus::INPUT_NEEDED
    } else if state.active_turn.is_some() {
        SessionStatus::IN_PROGRESS
    } else {
        SessionStatus::IDLE
    };
    and_not(state.status, STATUS_ACTIVITY_MASK).or(activity)
}

/// Go `refreshSummaryStatus`.
fn refresh_summary_status(state: &mut ChatState) {
    state.status = summary_status(state, None);
}

// ─── Active-turn helpers ───────────────────────────────────────────────

/// Go `endTurn`: moves the active turn into history, cancelling every
/// tool call that never reached a terminal state.
fn end_turn(
    state: &mut ChatState,
    turn_id: &str,
    duration: i64,
    turn_state: TurnState,
    terminal_status: Option<SessionStatus>,
    error_part: Option<&ErrorResponsePart>,
) -> ReduceOutcome {
    if state.active_turn.as_ref().is_none_or(|t| t.id != turn_id) {
        return ReduceOutcome::NoOp;
    }
    let active = state.active_turn.take().expect("checked above");

    let mut parts = Vec::with_capacity(active.response_parts.len());
    for part in active.response_parts {
        let tc = match &part {
            ResponsePart::ToolCall(tc) => &tc.tool_call,
            _ => {
                parts.push(part);
                continue;
            }
        };
        if matches!(
            tc,
            ToolCallState::Completed(_) | ToolCallState::Cancelled(_)
        ) {
            parts.push(part);
            continue;
        }
        let common = tool_call_meta(tc);
        let invocation = tool_call_invocation_message(tc);
        let cancelled = ToolCallCancelledState {
            status: ToolCallStatus::Cancelled,
            tool_call_id: common.id,
            tool_name: common.name,
            display_name: common.display_name,
            intention: common.intention,
            tool_input: common.tool_input,
            contributor: common.contributor,
            meta: common.meta,
            invocation_message: invocation,
            reason: ToolCallCancellationReason::Skipped,
            ..Default::default()
        };
        parts.push(ResponsePart::ToolCall(ToolCallResponsePart {
            kind: ResponsePartKind::ToolCall,
            tool_call: ToolCallState::Cancelled(cancelled),
        }));
    }
    if let Some(error_part) = error_part {
        parts.push(ResponsePart::Error(error_part.clone()));
    }

    // Defensive clamp: duration is producer-supplied; negative is nonsensical.
    let duration = duration.max(0);
    let modified_at = add_milliseconds_to_timestamp(&active.started_at, duration);
    state.turns.push(Turn {
        id: active.id,
        started_at: Some(active.started_at),
        duration: Some(duration),
        message: active.message,
        response_parts: parts,
        usage: active.usage,
        state: turn_state,
    });
    state.modified_at = modified_at;
    state.status = summary_status(state, terminal_status);
    ReduceOutcome::Applied
}

/// Go `upsertInputRequest`.
fn upsert_input_request(state: &mut ChatState, mut req: ChatInputRequest) -> ReduceOutcome {
    let Some(active) = state.active_turn.as_mut() else {
        return ReduceOutcome::NoOp;
    };
    let existing = active.response_parts.iter_mut().find(|part| {
        matches!(part, ResponsePart::InputRequest(input)
            if input.response.is_none() && input.request.id == req.id)
    });
    let new_part = |req| {
        ResponsePart::InputRequest(InputRequestResponsePart {
            kind: ResponsePartKind::InputRequest,
            request: req,
            response: None,
        })
    };
    match existing {
        Some(part) => {
            if let ResponsePart::InputRequest(input) = part {
                // Go: `req.Answers == nil`; an empty map is indistinguishable here.
                if req.answers.is_empty() {
                    req.answers = std::mem::take(&mut input.request.answers);
                }
            }
            *part = new_part(req);
        }
        None => active.response_parts.push(new_part(req)),
    }
    state.status = summary_status(state, None);
    state.status = with_status_flag(state.status, SessionStatus::IS_READ, false);
    ReduceOutcome::Applied
}

// ─── Active-turn mutation helpers ──────────────────────────────────────

/// Go `updateToolCall`: replaces the matching tool call of the active turn
/// with `updater`'s result.
fn update_tool_call(
    state: &mut ChatState,
    turn_id: &str,
    target_tool_call_id: &str,
    updater: impl FnOnce(ToolCallState) -> ToolCallState,
) -> ReduceOutcome {
    let Some(active) = state.active_turn.as_mut().filter(|t| t.id == turn_id) else {
        return ReduceOutcome::NoOp;
    };
    for part in &mut active.response_parts {
        let ResponsePart::ToolCall(tc) = part else {
            continue;
        };
        if tool_call_id(&tc.tool_call) == target_tool_call_id {
            let current = std::mem::take(&mut tc.tool_call);
            tc.tool_call = updater(current);
            return ReduceOutcome::Applied;
        }
    }
    ReduceOutcome::NoOp
}

/// Go `updateResponsePart`: tool calls match on their call id, markdown and
/// reasoning parts on their part id.
fn update_response_part(
    state: &mut ChatState,
    turn_id: &str,
    part_id: &str,
    updater: impl FnOnce(&mut ResponsePart),
) -> ReduceOutcome {
    let Some(active) = state.active_turn.as_mut().filter(|t| t.id == turn_id) else {
        return ReduceOutcome::NoOp;
    };
    for part in &mut active.response_parts {
        let id = match &*part {
            ResponsePart::ToolCall(v) => tool_call_id(&v.tool_call),
            ResponsePart::Markdown(v) => v.id.as_str(),
            ResponsePart::Reasoning(v) => v.id.as_str(),
            _ => "",
        };
        if !id.is_empty() && id == part_id {
            updater(part);
            return ReduceOutcome::Applied;
        }
    }
    ReduceOutcome::NoOp
}

/// Applies `outcome`-gated status refresh (Go: `if res == Applied {
/// refreshSummaryStatus(state) }`).
fn refreshed(state: &mut ChatState, outcome: ReduceOutcome) -> ReduceOutcome {
    if outcome == ReduceOutcome::Applied {
        refresh_summary_status(state);
    }
    outcome
}

// ─── Chat Reducer ──────────────────────────────────────────────────────

/// Go `ApplyActionToChat`: applies `action` to the chat state in place.
/// Returns [`ReduceOutcome::OutOfScope`] for actions that target a
/// different state tree.
pub fn apply_action_to_chat(state: &mut ChatState, action: &StateAction) -> ReduceOutcome {
    match action {
        StateAction::ChatTurnStarted(a) => apply_turn_started(state, a),
        StateAction::ChatDelta(a) => update_response_part(state, &a.turn_id, &a.part_id, |p| {
            if let ResponsePart::Markdown(m) = p {
                m.content.push_str(&a.content);
            }
        }),
        StateAction::ChatResponsePart(a) => {
            let Some(active) = state.active_turn.as_mut().filter(|t| t.id == a.turn_id) else {
                return ReduceOutcome::NoOp;
            };
            if matches!(a.part, ResponsePart::Error(_)) {
                return ReduceOutcome::NoOp;
            }
            active.response_parts.push(a.part.clone());
            ReduceOutcome::Applied
        }
        StateAction::ChatTurnComplete(a) => end_turn(
            state,
            &a.turn_id,
            a.duration,
            TurnState::Complete,
            None,
            None,
        ),
        StateAction::ChatTurnCancelled(a) => end_turn(
            state,
            &a.turn_id,
            a.duration,
            TurnState::Cancelled,
            None,
            None,
        ),
        StateAction::ChatError(a) => end_turn(
            state,
            &a.turn_id,
            a.duration,
            TurnState::Error,
            Some(SessionStatus::ERROR),
            Some(&a.part),
        ),
        StateAction::ChatTurnResume(a) => {
            if state.active_turn.is_some() {
                return ReduceOutcome::NoOp;
            }
            let Some(turn) = state.turns.last() else {
                return ReduceOutcome::NoOp;
            };
            if turn.id != a.turn_id || turn.state != TurnState::Error || !has_resumable_error(turn)
            {
                return ReduceOutcome::NoOp;
            }
            let turn = state.turns.pop().expect("checked above");
            let started_at = turn.started_at.unwrap_or_else(|| state.modified_at.clone());
            state.active_turn = Some(ActiveTurn {
                id: turn.id,
                started_at,
                message: turn.message,
                response_parts: turn.response_parts,
                usage: turn.usage,
            });
            state.status =
                with_status_flag(summary_status(state, None), SessionStatus::IS_READ, false);
            ReduceOutcome::Applied
        }
        StateAction::ChatActivityChanged(a) => {
            state.activity = a.activity.clone();
            ReduceOutcome::Applied
        }
        StateAction::ChatBackgroundWorkSet(a) => {
            let Some(id) = background_work_id(&a.work) else {
                return ReduceOutcome::NoOp;
            };
            let work = state.background_work.get_or_insert_with(Vec::new);
            if let Some(slot) = work
                .iter_mut()
                .find(|w| background_work_id(w).as_deref() == Some(id.as_str()))
            {
                *slot = a.work.clone();
                return ReduceOutcome::Applied;
            }
            work.push(a.work.clone());
            ReduceOutcome::Applied
        }
        StateAction::ChatBackgroundWorkRemoved(a) => {
            let Some(work) = state.background_work.as_mut() else {
                return ReduceOutcome::NoOp;
            };
            match work
                .iter()
                .position(|w| background_work_id(w).as_deref() == Some(a.id.as_str()))
            {
                Some(i) => {
                    work.remove(i);
                    ReduceOutcome::Applied
                }
                None => ReduceOutcome::NoOp,
            }
        }
        StateAction::ChatMovableChanged(a) => {
            state.movable = Some(a.movable);
            ReduceOutcome::Applied
        }
        StateAction::ChatChangesetsChanged(a) => {
            state.changesets = a.changesets.clone();
            ReduceOutcome::Applied
        }
        StateAction::ChatCanvasesChanged(a) => {
            state.canvases = a.canvases.clone();
            ReduceOutcome::Applied
        }
        StateAction::ChatWorkingDirectorySet(a) => {
            if state.working_directories.contains(&a.directory) {
                return ReduceOutcome::NoOp;
            }
            state.working_directories.push(a.directory.clone());
            ReduceOutcome::Applied
        }
        StateAction::ChatWorkingDirectoryRemoved(a) => {
            match state
                .working_directories
                .iter()
                .position(|d| *d == a.directory)
            {
                Some(i) => {
                    state.working_directories.remove(i);
                    ReduceOutcome::Applied
                }
                None => ReduceOutcome::NoOp,
            }
        }
        StateAction::ChatToolCallStart(a) => {
            let Some(active) = state.active_turn.as_mut().filter(|t| t.id == a.turn_id) else {
                return ReduceOutcome::NoOp;
            };
            active
                .response_parts
                .push(ResponsePart::ToolCall(ToolCallResponsePart {
                    kind: ResponsePartKind::ToolCall,
                    tool_call: ToolCallState::Streaming(ToolCallStreamingState {
                        status: ToolCallStatus::Streaming,
                        tool_call_id: a.tool_call_id.clone(),
                        tool_name: a.tool_name.clone(),
                        display_name: a.display_name.clone(),
                        intention: a.intention.clone(),
                        contributor: a.contributor.clone(),
                        meta: a.meta.clone(),
                        ..Default::default()
                    }),
                }));
            ReduceOutcome::Applied
        }
        StateAction::ChatToolCallDelta(a) => apply_tool_call_delta(state, a),
        StateAction::ChatToolCallReady(a) => {
            let res = apply_tool_call_ready(state, a);
            refreshed(state, res)
        }
        StateAction::ChatToolCallConfirmed(a) => {
            let res = apply_tool_call_confirmed(state, a);
            refreshed(state, res)
        }
        StateAction::ChatToolCallComplete(a) => {
            let res = apply_tool_call_complete(state, a);
            refreshed(state, res)
        }
        StateAction::ChatToolCallResultConfirmed(a) => {
            let res = apply_tool_call_result_confirmed(state, a);
            refreshed(state, res)
        }
        StateAction::ChatToolCallContentChanged(a) => {
            update_tool_call(state, &a.turn_id, &a.tool_call_id, |mut tc| {
                if let ToolCallState::Running(r) = &mut tc {
                    if !a.meta.is_empty() {
                        r.meta = a.meta.clone();
                    }
                    r.content = a.content.clone();
                }
                tc
            })
        }
        StateAction::ChatToolCallAuthRequired(a) => {
            let res = apply_tool_call_auth_required(state, a);
            refreshed(state, res)
        }
        StateAction::ChatToolCallAuthResolved(a) => {
            let res = apply_tool_call_auth_resolved(state, a);
            refreshed(state, res)
        }
        StateAction::ChatUsage(a) => {
            let Some(active) = state.active_turn.as_mut().filter(|t| t.id == a.turn_id) else {
                return ReduceOutcome::NoOp;
            };
            active.usage = Some(a.usage.clone());
            ReduceOutcome::Applied
        }
        StateAction::ChatReasoning(a) => update_response_part(state, &a.turn_id, &a.part_id, |p| {
            if let ResponsePart::Reasoning(r) = p {
                r.content.push_str(&a.content);
                if a.started_at.is_some() {
                    r.started_at = a.started_at.clone();
                }
                if a.duration.is_some() {
                    r.duration = a.duration;
                }
            }
        }),
        StateAction::ChatTruncated(a) => apply_truncated(state, a.turn_id.as_deref()),
        StateAction::ChatTurnsLoaded(a) => {
            let existing: HashSet<&str> = state.turns.iter().map(|t| t.id.as_str()).collect();
            let mut turns: Vec<Turn> = a
                .turns
                .iter()
                .filter(|t| !existing.contains(t.id.as_str()))
                .cloned()
                .collect();
            turns.append(&mut state.turns);
            state.turns = turns;
            state.turns_next_cursor = a.turns_next_cursor.clone();
            ReduceOutcome::Applied
        }
        StateAction::ChatInputRequested(a) => upsert_input_request(state, a.request.clone()),
        StateAction::ChatInputAnswerChanged(a) => apply_input_answer_changed(state, a),
        StateAction::ChatInputCompleted(a) => apply_input_completed(state, a),
        StateAction::ChatPendingMessageSet(a) => {
            let entry = PendingMessage {
                id: a.id.clone(),
                kind: Some(a.kind.clone()),
                message: a.message.clone(),
            };
            if a.kind == PendingMessageKind::Steering {
                state.steering_message = Some(entry.clone());
            } else if state
                .steering_message
                .as_ref()
                .is_some_and(|m| m.id == a.id)
            {
                state.steering_message = None;
            }
            if let Some(slot) = state.queued_messages.iter_mut().find(|m| m.id == entry.id) {
                *slot = entry;
                return ReduceOutcome::Applied;
            }
            state.queued_messages.push(entry);
            ReduceOutcome::Applied
        }
        StateAction::ChatPendingMessageRemoved(a) => {
            let mut outcome = ReduceOutcome::NoOp;
            if a.kind == PendingMessageKind::Steering
                && state
                    .steering_message
                    .as_ref()
                    .is_some_and(|m| m.id == a.id)
            {
                state.steering_message = None;
                outcome = ReduceOutcome::Applied;
            }
            let found = state.queued_messages.iter().position(|m| {
                let kind = m.kind.clone().unwrap_or(PendingMessageKind::Queued);
                m.id == a.id && kind == a.kind
            });
            if let Some(i) = found {
                state.queued_messages.remove(i);
                return ReduceOutcome::Applied;
            }
            outcome
        }
        StateAction::ChatQueuedMessagesReordered(a) => {
            // Go: `QueuedMessages == nil`; an empty list is indistinguishable here.
            if state.queued_messages.is_empty() {
                return ReduceOutcome::NoOp;
            }
            let by_id: HashMap<&str, &PendingMessage> = state
                .queued_messages
                .iter()
                .map(|m| (m.id.as_str(), m))
                .collect();
            let mut reordered = Vec::with_capacity(by_id.len());
            let mut seen: HashSet<&str> = HashSet::with_capacity(by_id.len());
            for id in &a.order {
                if let Some(msg) = by_id.get(id.as_str()) {
                    if seen.insert(id.as_str()) {
                        reordered.push((*msg).clone());
                    }
                }
            }
            // Messages absent from `order` keep their relative order (mirrors
            // the canonical TypeScript reducer).
            for m in &state.queued_messages {
                if !seen.contains(m.id.as_str()) {
                    reordered.push(m.clone());
                }
            }
            state.queued_messages = reordered;
            ReduceOutcome::Applied
        }
        StateAction::ChatDraftChanged(a) => {
            state.draft = a.draft.clone();
            ReduceOutcome::Applied
        }
        StateAction::ChatIsReadChanged(a) => {
            state.status = with_status_flag(state.status, SessionStatus::IS_READ, a.is_read);
            ReduceOutcome::Applied
        }
        StateAction::ChatIsArchivedChanged(a) => {
            state.status =
                with_status_flag(state.status, SessionStatus::IS_ARCHIVED, a.is_archived);
            ReduceOutcome::Applied
        }
        StateAction::ChatConfigChanged(a) => {
            let config = state.config.get_or_insert_with(ChatConfigState::default);
            if a.replace == Some(true) {
                config.values = BTreeMap::new();
            }
            for (k, v) in &a.config {
                config.values.insert(k.clone(), v.clone());
            }
            ReduceOutcome::Applied
        }
        StateAction::ChatMoved(a) => {
            state.provider = a.provider.clone();
            if let Some(config) = state.config.as_mut() {
                config.schema = a.schema.clone();
            } else if a.schema.is_some() {
                state.config = Some(ChatConfigState {
                    schema: a.schema.clone(),
                    values: BTreeMap::new(),
                });
            }
            ReduceOutcome::Applied
        }
        _ => ReduceOutcome::OutOfScope,
    }
}

/// Go `backgroundWorkID`: unknown kinds from newer hosts still carry the
/// common `id`, so they can be replaced and removed.
fn background_work_id(w: &BackgroundWork) -> Option<String> {
    match w {
        BackgroundWork::Shell(v) => Some(v.id.clone()),
        BackgroundWork::Subagent(v) => Some(v.id.clone()),
        BackgroundWork::Unknown(raw) => raw
            .get("id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string),
    }
}

/// Go `applyTurnStarted`.
fn apply_turn_started(state: &mut ChatState, a: &ChatTurnStartedAction) -> ReduceOutcome {
    state.active_turn = Some(ActiveTurn {
        id: a.turn_id.clone(),
        started_at: a.started_at.clone(),
        message: a.message.clone(),
        response_parts: Vec::new(),
        usage: None,
    });
    state.status = summary_status(state, None);
    state.modified_at = a.started_at.clone();
    state.status = with_status_flag(state.status, SessionStatus::IS_READ, false);

    if let Some(qmid) = &a.queued_message_id {
        if state
            .steering_message
            .as_ref()
            .is_some_and(|m| m.id == *qmid)
        {
            state.steering_message = None;
        }
        state.queued_messages.retain(|m| m.id != *qmid);
    }
    ReduceOutcome::Applied
}

/// Go `applyToolCallDelta`.
fn apply_tool_call_delta(state: &mut ChatState, a: &ChatToolCallDeltaAction) -> ReduceOutcome {
    update_tool_call(state, &a.turn_id, &a.tool_call_id, |mut tc| {
        if let ToolCallState::Streaming(s) = &mut tc {
            if !a.meta.is_empty() {
                s.meta = a.meta.clone();
            }
            if let Some(content) = &a.content {
                s.partial_input
                    .get_or_insert_with(String::new)
                    .push_str(content);
            }
            if a.invocation_message.is_some() {
                s.invocation_message = a.invocation_message.clone();
            }
        }
        tc
    })
}

/// Go `refineToolCallContributor`: a client contributor can only be refined
/// by the same client; a non-client contributor is never downgraded to a
/// client one.
fn refine_tool_call_contributor(
    current: Option<ToolCallContributor>,
    next: Option<&ToolCallContributor>,
) -> Option<ToolCallContributor> {
    let Some(next) = next else {
        return current;
    };
    if let Some(ToolCallContributor::Client(current_client)) = &current {
        if let ToolCallContributor::Client(next_client) = next {
            if next_client.client_id == current_client.client_id {
                return Some(next.clone());
            }
        }
        return current;
    }
    if matches!(next, ToolCallContributor::Client(_)) {
        return current;
    }
    Some(next.clone())
}

/// Go `applyToolCallReady`.
fn apply_tool_call_ready(state: &mut ChatState, a: &ChatToolCallReadyAction) -> ReduceOutcome {
    update_tool_call(state, &a.turn_id, &a.tool_call_id, |tc| {
        let mut common = tool_call_meta(&tc);
        if a.intention.is_some() {
            common.intention = a.intention.clone();
        }
        if a.tool_input.is_some() {
            common.tool_input = a.tool_input.clone();
        }
        common.contributor =
            refine_tool_call_contributor(common.contributor, a.contributor.as_ref());
        if !a.meta.is_empty() {
            common.meta = a.meta.clone();
        }
        let pending = match &tc {
            ToolCallState::PendingConfirmation(v) => Some(v),
            ToolCallState::Streaming(_) | ToolCallState::Running(_) => None,
            _ => return tc,
        };
        if let Some(confirmed) = &a.confirmed {
            return ToolCallState::Running(ToolCallRunningState {
                status: ToolCallStatus::Running,
                tool_call_id: common.id,
                tool_name: common.name,
                display_name: common.display_name,
                intention: common.intention,
                tool_input: common.tool_input,
                contributor: common.contributor,
                meta: common.meta,
                invocation_message: a.invocation_message.clone(),
                confirmed: confirmed.clone(),
                ..Default::default()
            });
        }
        let mut next = ToolCallPendingConfirmationState {
            status: ToolCallStatus::PendingConfirmation,
            tool_call_id: common.id,
            tool_name: common.name,
            display_name: common.display_name,
            intention: common.intention,
            tool_input: common.tool_input,
            contributor: common.contributor,
            meta: common.meta,
            invocation_message: a.invocation_message.clone(),
            confirmation_title: a.confirmation_title.clone(),
            risk_assessment: a.risk_assessment.clone(),
            edits: a.edits.clone(),
            editable: a.editable,
            options: a.options.clone(),
        };
        if let Some(pending) = pending {
            if next.confirmation_title.is_none() {
                next.confirmation_title = pending.confirmation_title.clone();
            }
            if next.risk_assessment.is_none() {
                next.risk_assessment = pending.risk_assessment.clone();
            }
            if next.edits.is_none() {
                next.edits = pending.edits.clone();
            }
            if next.editable.is_none() {
                next.editable = pending.editable;
            }
            // Go: `Options == nil`; an empty list is indistinguishable here.
            if next.options.is_empty() {
                next.options = pending.options.clone();
            }
        }
        ToolCallState::PendingConfirmation(next)
    })
}

/// Go `resolveSelectedOption`.
fn resolve_selected_option(
    options: &[ConfirmationOption],
    id: Option<&String>,
) -> Option<ConfirmationOption> {
    let id = id?;
    options.iter().find(|o| o.id == *id).cloned()
}

/// Go `applyToolCallConfirmed`.
fn apply_tool_call_confirmed(
    state: &mut ChatState,
    a: &ChatToolCallConfirmedAction,
) -> ReduceOutcome {
    update_tool_call(state, &a.turn_id, &a.tool_call_id, |tc| {
        let ToolCallState::PendingConfirmation(s) = tc else {
            return tc;
        };
        let selected = resolve_selected_option(&s.options, a.selected_option_id.as_ref());
        let meta = if a.meta.is_empty() {
            s.meta
        } else {
            a.meta.clone()
        };
        if a.approved {
            let mut tool_input = s.tool_input;
            if let (
                Some(edited),
                Some(ToolInput {
                    inline: Some(_), ..
                }),
            ) = (&a.edited_tool_input, &tool_input)
            {
                tool_input = Some(ToolInput {
                    inline: Some(edited.clone()),
                    ..Default::default()
                });
            }
            return ToolCallState::Running(ToolCallRunningState {
                status: ToolCallStatus::Running,
                tool_call_id: s.tool_call_id,
                tool_name: s.tool_name,
                display_name: s.display_name,
                intention: s.intention,
                tool_input,
                contributor: s.contributor,
                meta,
                invocation_message: s.invocation_message,
                confirmed: a
                    .confirmed
                    .clone()
                    .unwrap_or(ToolCallConfirmationReason::NotNeeded),
                selected_option: selected,
                ..Default::default()
            });
        }
        ToolCallState::Cancelled(ToolCallCancelledState {
            status: ToolCallStatus::Cancelled,
            tool_call_id: s.tool_call_id,
            tool_name: s.tool_name,
            display_name: s.display_name,
            intention: s.intention,
            tool_input: s.tool_input,
            contributor: s.contributor,
            meta,
            invocation_message: s.invocation_message,
            reason: a
                .reason
                .clone()
                .unwrap_or(ToolCallCancellationReason::Denied),
            reason_message: a.reason_message.clone(),
            user_suggestion: a.user_suggestion.clone(),
            selected_option: selected,
        })
    })
}

/// Go `applyToolCallComplete`.
fn apply_tool_call_complete(
    state: &mut ChatState,
    a: &ChatToolCallCompleteAction,
) -> ReduceOutcome {
    update_tool_call(state, &a.turn_id, &a.tool_call_id, |tc| {
        let mut common = tool_call_meta(&tc);
        if !a.meta.is_empty() {
            common.meta = a.meta.clone();
        }
        let mut pre_auth_content: Vec<ToolResultContent> = Vec::new();
        let mut from_auth_required = false;
        let (invocation, tool_input, confirmed, selected_option) = match &tc {
            ToolCallState::Running(v) => (
                v.invocation_message.clone(),
                v.tool_input.clone(),
                v.confirmed.clone(),
                v.selected_option.clone(),
            ),
            ToolCallState::PendingConfirmation(v) => (
                v.invocation_message.clone(),
                v.tool_input.clone(),
                ToolCallConfirmationReason::NotNeeded,
                None,
            ),
            // A failed completion cancels an auth-required MCP call; a
            // successful one is invalid (execution never resumed) and ignored.
            // Partial pre-auth content survives unless the result has its own.
            ToolCallState::AuthRequired(v) => {
                if a.result.success {
                    return tc;
                }
                pre_auth_content = v.content.clone();
                from_auth_required = true;
                (
                    v.invocation_message.clone(),
                    v.tool_input.clone(),
                    v.confirmed.clone(),
                    v.selected_option.clone(),
                )
            }
            _ => return tc,
        };
        // Go: `Result.Content == nil`; an empty list is indistinguishable here.
        let content = if a.result.content.is_empty() {
            pre_auth_content
        } else {
            a.result.content.clone()
        };
        // Cancelling from auth-required always completes terminally: it must
        // never enter pending-result-confirmation.
        let requires_result_confirmation =
            a.requires_result_confirmation == Some(true) && !from_auth_required;
        if requires_result_confirmation {
            return ToolCallState::PendingResultConfirmation(
                ToolCallPendingResultConfirmationState {
                    status: ToolCallStatus::PendingResultConfirmation,
                    tool_call_id: common.id,
                    tool_name: common.name,
                    display_name: common.display_name,
                    intention: common.intention,
                    tool_input,
                    contributor: common.contributor,
                    meta: common.meta,
                    invocation_message: invocation,
                    success: a.result.success,
                    past_tense_message: a.result.past_tense_message.clone(),
                    content,
                    structured_content: a.result.structured_content.clone(),
                    result_metadata: a.result.result_metadata.clone(),
                    error: a.result.error.clone(),
                    confirmed,
                    selected_option,
                },
            );
        }
        ToolCallState::Completed(ToolCallCompletedState {
            status: ToolCallStatus::Completed,
            tool_call_id: common.id,
            tool_name: common.name,
            display_name: common.display_name,
            intention: common.intention,
            tool_input,
            contributor: common.contributor,
            meta: common.meta,
            invocation_message: invocation,
            success: a.result.success,
            past_tense_message: a.result.past_tense_message.clone(),
            content,
            structured_content: a.result.structured_content.clone(),
            result_metadata: a.result.result_metadata.clone(),
            error: a.result.error.clone(),
            confirmed,
            selected_option,
        })
    })
}

/// Go `applyToolCallResultConfirmed`.
fn apply_tool_call_result_confirmed(
    state: &mut ChatState,
    a: &ChatToolCallResultConfirmedAction,
) -> ReduceOutcome {
    update_tool_call(state, &a.turn_id, &a.tool_call_id, |tc| {
        let ToolCallState::PendingResultConfirmation(s) = tc else {
            return tc;
        };
        let meta = if a.meta.is_empty() {
            s.meta
        } else {
            a.meta.clone()
        };
        if a.approved {
            return ToolCallState::Completed(ToolCallCompletedState {
                status: ToolCallStatus::Completed,
                tool_call_id: s.tool_call_id,
                tool_name: s.tool_name,
                display_name: s.display_name,
                intention: s.intention,
                tool_input: s.tool_input,
                contributor: s.contributor,
                meta,
                invocation_message: s.invocation_message,
                success: s.success,
                past_tense_message: s.past_tense_message,
                content: s.content,
                structured_content: s.structured_content,
                result_metadata: s.result_metadata,
                error: s.error,
                confirmed: s.confirmed,
                selected_option: s.selected_option,
            });
        }
        ToolCallState::Cancelled(ToolCallCancelledState {
            status: ToolCallStatus::Cancelled,
            tool_call_id: s.tool_call_id,
            tool_name: s.tool_name,
            display_name: s.display_name,
            intention: s.intention,
            tool_input: s.tool_input,
            contributor: s.contributor,
            meta,
            invocation_message: s.invocation_message,
            reason: ToolCallCancellationReason::ResultDenied,
            selected_option: s.selected_option,
            ..Default::default()
        })
    })
}

/// Go `applyToolCallAuthRequired`: only running MCP-contributed calls can
/// pause for authentication.
fn apply_tool_call_auth_required(
    state: &mut ChatState,
    a: &ChatToolCallAuthRequiredAction,
) -> ReduceOutcome {
    update_tool_call(state, &a.turn_id, &a.tool_call_id, |tc| {
        let ToolCallState::Running(s) = tc else {
            return tc;
        };
        if !matches!(s.contributor, Some(ToolCallContributor::Mcp(_))) {
            return ToolCallState::Running(s);
        }
        let meta = if a.meta.is_empty() {
            s.meta
        } else {
            a.meta.clone()
        };
        ToolCallState::AuthRequired(ToolCallAuthRequiredState {
            status: ToolCallStatus::AuthRequired,
            tool_call_id: s.tool_call_id,
            tool_name: s.tool_name,
            display_name: s.display_name,
            intention: s.intention,
            tool_input: s.tool_input,
            contributor: s.contributor,
            meta,
            invocation_message: s.invocation_message,
            confirmed: s.confirmed,
            selected_option: s.selected_option,
            auth: a.auth.clone(),
            content: s.content,
        })
    })
}

/// Go `applyToolCallAuthResolved`.
fn apply_tool_call_auth_resolved(
    state: &mut ChatState,
    a: &ChatToolCallAuthResolvedAction,
) -> ReduceOutcome {
    update_tool_call(state, &a.turn_id, &a.tool_call_id, |tc| {
        let ToolCallState::AuthRequired(s) = tc else {
            return tc;
        };
        let meta = if a.meta.is_empty() {
            s.meta
        } else {
            a.meta.clone()
        };
        ToolCallState::Running(ToolCallRunningState {
            status: ToolCallStatus::Running,
            tool_call_id: s.tool_call_id,
            tool_name: s.tool_name,
            display_name: s.display_name,
            intention: s.intention,
            tool_input: s.tool_input,
            contributor: s.contributor,
            meta,
            invocation_message: s.invocation_message,
            confirmed: s.confirmed,
            selected_option: s.selected_option,
            content: s.content,
        })
    })
}

/// Go `applyTruncated`: `None` clears history; otherwise keeps turns up to
/// and including `turn_id`.
fn apply_truncated(state: &mut ChatState, turn_id: Option<&str>) -> ReduceOutcome {
    match turn_id {
        None => {
            state.turns = Vec::new();
            state.turns_next_cursor = None;
        }
        Some(turn_id) => {
            let Some(idx) = state.turns.iter().position(|t| t.id == turn_id) else {
                return ReduceOutcome::NoOp;
            };
            state.turns.truncate(idx + 1);
        }
    }
    state.active_turn = None;
    state.status = summary_status(state, None);
    ReduceOutcome::Applied
}

/// Go `applyInputAnswerChanged`.
fn apply_input_answer_changed(
    state: &mut ChatState,
    a: &ChatInputAnswerChangedAction,
) -> ReduceOutcome {
    let Some(active) = state.active_turn.as_mut() else {
        return ReduceOutcome::NoOp;
    };
    for part in &mut active.response_parts {
        let ResponsePart::InputRequest(input) = part else {
            continue;
        };
        if input.response.is_some() || input.request.id != a.request_id {
            continue;
        }
        let answers = &mut input.request.answers;
        match &a.answer {
            None => {
                answers.remove(&a.question_id);
            }
            Some(answer) => {
                answers.insert(a.question_id.clone(), answer.clone());
            }
        }
        return ReduceOutcome::Applied;
    }
    ReduceOutcome::NoOp
}

/// Go `ChatInputCompletedAction` branch: merges the final answers over the
/// draft answers and records the response.
fn apply_input_completed(state: &mut ChatState, a: &ChatInputCompletedAction) -> ReduceOutcome {
    let Some(active) = state.active_turn.as_mut() else {
        return ReduceOutcome::NoOp;
    };
    for part in &mut active.response_parts {
        let ResponsePart::InputRequest(input) = part else {
            continue;
        };
        if input.response.is_some() || input.request.id != a.request_id {
            continue;
        }
        let mut request = input.request.clone();
        let mut final_answers: BTreeMap<String, ChatInputAnswer> =
            std::mem::take(&mut request.answers);
        for (k, v) in &a.answers {
            final_answers.insert(k.clone(), v.clone());
        }
        request.answers = final_answers;
        *part = ResponsePart::InputRequest(InputRequestResponsePart {
            kind: ResponsePartKind::InputRequest,
            request,
            response: Some(a.response.clone()),
        });
        refresh_summary_status(state);
        return ReduceOutcome::Applied;
    }
    ReduceOutcome::NoOp
}
