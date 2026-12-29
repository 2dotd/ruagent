//! Port of `pkg/ahphost/chats/chat_actions.go`.

use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

use super::clienttools::{client_tool_call, declined_result, run_by, tool_result};
use super::runner::ChatRunner;
use super::state::{lock, ChatChannel};
use super::Chats;
use crate::ahphost::protocol::{reject, server::ValidateFn, Channel, Error, Rule, Server};
use crate::ahphost::types::{
    ChatDraftChangedAction, ChatInputAnswer, ChatInputAnswerChangedAction,
    ChatInputCompletedAction, ChatInputRequest, ChatIsArchivedChangedAction,
    ChatIsReadChangedAction, ChatPendingMessageRemovedAction, ChatPendingMessageSetAction,
    ChatQueuedMessagesReorderedAction, ChatState, ChatToolCallCompleteAction,
    ChatToolCallConfirmedAction, ChatToolCallContentChangedAction,
    ChatToolCallResultConfirmedAction, ChatTruncatedAction, ChatTurnCancelledAction,
    ChatTurnResumeAction, ChatTurnStartedAction, PendingMessage, PendingMessageKind, ResponsePart,
    SessionLifecycle, SessionState, ToolCallState, TurnState, URI,
};

/// Go `errNoResultConfirmation`.
const ERR_NO_RESULT_CONFIRMATION: &str = "this host does not hold tool results for confirmation";

/// Go's `errors.New` as a rule refusal: only the message travels.
pub(crate) fn refusal(message: impl Into<String>) -> Error {
    Error::new(0, message)
}

impl Chats {
    pub(crate) fn register_chat_actions(self: &Arc<Self>, s: &Server) {
        let cs = self.clone();
        s.on_action(move |_ctx, channel: URI, a: ChatTurnStartedAction| {
            // Built before the hub lock: chat attachments read other chats.
            let prompt = cs.prompt(&a.message);
            let model = model_id(&a.message);
            let checker = cs.clone();
            let a2 = a.clone();
            let prompt_err = prompt.as_ref().err().cloned();
            let validate = on_chat(move |chat, owner| {
                if let Some(e) = &prompt_err {
                    return Err(e.clone());
                }
                checker.check_model(&owner.provider, &a2.message)?;
                // The reducer parses it when the turn ends.
                if chrono::DateTime::parse_from_rfc3339(&a2.started_at).is_err() {
                    return Err("startedAt is not an RFC 3339 timestamp".into());
                }
                if owner.lifecycle != SessionLifecycle::Ready {
                    return Err("the session is not ready".into());
                }
                if chat.active_turn.is_some() {
                    return Err("a turn is in progress".into());
                }
                if a2.turn_id.is_empty() || has_turn(chat, &a2.turn_id) {
                    return Err("the turn needs a new turnId".into());
                }
                if a2.queued_message_id.is_some() {
                    return Err("the host starts queued messages itself".into());
                }
                Ok(())
            });
            let cs = cs.clone();
            let effect = prompt.ok().map(|prompt| {
                Arc::new(move || {
                    let now = (cs.now)();
                    cs.run_turn(
                        &cs.ctx,
                        &channel,
                        &a.turn_id,
                        prompt.clone(),
                        model.clone(),
                        now,
                    );
                }) as Arc<dyn Fn() + Send + Sync>
            });
            Rule { validate, effect }
        });

        let cs = self.clone();
        s.on_action(move |_ctx, channel: URI, a: ChatTurnCancelledAction| {
            let a2 = a.clone();
            Rule {
                validate: on_chat(move |chat, _| {
                    if chat.active_turn.as_ref().is_none_or(|t| t.id != a2.turn_id) {
                        return Err("no such active turn".into());
                    }
                    // The reducer converts it to a duration.
                    if a2.duration < 0 || a2.duration > i64::MAX / 1_000_000 {
                        return Err("invalid duration".into());
                    }
                    Ok(())
                }),
                effect: cs.with_runner(channel, move |r| r.cancel(&a.turn_id)),
            }
        });

        let cs = self.clone();
        s.on_action(move |_ctx, channel: URI, a: ChatTurnResumeAction| {
            let turn_id = a.turn_id.clone();
            let ctx = cs.ctx.clone();
            let chan = channel.clone();
            Rule {
                validate: on_chat(move |chat, _| {
                    if !resumable(chat, &turn_id) {
                        return Err("the turn is not the latest resumable failed turn".into());
                    }
                    Ok(())
                }),
                effect: cs.with_runner(channel, move |r| {
                    if let Err(e) = r.resume(&ctx, &a.turn_id) {
                        tracing::warn!(chat = %chan, error = %e, "Failed to resume AHP turn");
                    }
                }),
            }
        });

        let cs = self.clone();
        s.on_action(move |_ctx, channel: URI, a: ChatTruncatedAction| {
            let turn_id = a.turn_id.clone();
            let chan = channel.clone();
            Rule {
                validate: on_chat(move |chat, _| {
                    if let Some(id) = &turn_id {
                        if !has_turn(chat, id) {
                            return Err("no such completed turn".into());
                        }
                    }
                    Ok(())
                }),
                effect: cs.with_runner(channel, move |r| {
                    if let Err(e) = r.truncate(a.turn_id.clone()) {
                        tracing::warn!(chat = %chan, error = %e, "Failed to truncate AHP chat");
                    }
                }),
            }
        });

        let cs = self.clone();
        s.on_action(move |ctx, channel: URI, a: ChatToolCallConfirmedAction| {
            let caller = ctx.client_id().to_string();
            // A client denies a call of its own tool it will not run.
            let declined = Arc::new(AtomicBool::new(false));
            let flag = declined.clone();
            let a2 = a.clone();
            let validate = on_chat(move |chat, _| {
                if a2.edited_tool_input.is_some() {
                    return Err("this host does not run edited tool input".into());
                }
                if let Ok(call) = client_tool_call(chat, &a2.turn_id, &a2.tool_call_id) {
                    if run_by(call, &caller) && !a2.approved {
                        flag.store(true, Ordering::Release);
                        return Ok(());
                    }
                }
                if !awaits_confirmation(chat, &a2.turn_id, &a2.tool_call_id) {
                    return Err("the tool call is not pending confirmation".into());
                }
                Ok(())
            });
            let cs = cs.clone();
            Rule {
                validate,
                effect: Some(Arc::new(move || {
                    let r = cs.runner(&channel);
                    if declined.load(Ordering::Acquire) {
                        if let Some(r) = r {
                            r.complete_client_call(&a.tool_call_id, declined_result(&a));
                        }
                        return;
                    }
                    if !r.is_some_and(|r| r.confirm(&cs.ctx, &a)) {
                        tracing::warn!(chat = %channel, tool_call_id = %a.tool_call_id, "AHP tool confirmation reached no waiting call");
                    }
                })),
            }
        });

        let cs = self.clone();
        s.on_action(move |ctx, channel: URI, a: ChatToolCallCompleteAction| {
            if a.requires_result_confirmation == Some(true) {
                return reject(refusal(ERR_NO_RESULT_CONFIRMATION));
            }
            Rule {
                validate: on_client_tool_call(
                    ctx.client_id().to_string(),
                    a.turn_id.clone(),
                    a.tool_call_id.clone(),
                    "only the client that runs the tool completes it",
                ),
                effect: cs.with_runner(channel, move |r| {
                    r.complete_client_call(&a.tool_call_id, tool_result(&a.result))
                }),
            }
        });

        s.on_action(
            |ctx, _channel: URI, a: ChatToolCallContentChangedAction| Rule {
                validate: on_client_tool_call(
                    ctx.client_id().to_string(),
                    a.turn_id,
                    a.tool_call_id,
                    "only the client that runs the tool reports its output",
                ),
                effect: None,
            },
        );

        s.on_action(
            |_ctx, _channel: URI, _a: ChatToolCallResultConfirmedAction| Rule {
                validate: on_chat(|_, _| Err(ERR_NO_RESULT_CONFIRMATION.into())),
                effect: None,
            },
        );

        let cs = self.clone();
        s.on_action(move |_ctx, channel: URI, a: ChatPendingMessageSetAction| {
            let runner = cs.runner(&channel);
            // Built before the hub lock, as a turn's: a message with
            // attachments the host cannot read is refused when sent.
            let prompt = cs.prompt(&a.message);
            let prompt_err = prompt.as_ref().err().cloned();
            let checker = cs.clone();
            let a2 = a.clone();
            let validating = runner.clone();
            let validate = on_chat(move |chat, owner| {
                if let Some(e) = &prompt_err {
                    return Err(e.clone());
                }
                checker.check_model(&owner.provider, &a2.message)?;
                if a2.id.is_empty() {
                    return Err("a pending message needs an id".into());
                }
                if a2.kind != PendingMessageKind::Queued && a2.kind != PendingMessageKind::Steering
                {
                    return Err("unknown pending message kind".into());
                }
                // An edit replaces what was handed over, unless the agent
                // read it.
                if let Some(r) = &validating {
                    if pending_message(chat, &a2.id).is_some() {
                        return r.withdraw_steer(&a2.id);
                    }
                }
                Ok(())
            });
            let cs = cs.clone();
            let effect = prompt.ok().map(|prompt| {
                Arc::new(move || {
                    let Some(runner) = &runner else {
                        return;
                    };
                    if a.kind == PendingMessageKind::Steering {
                        runner.steer(&a.id, prompt.clone());
                        return;
                    }
                    cs.consume_queued(&cs.ctx, &channel);
                }) as Arc<dyn Fn() + Send + Sync>
            });
            Rule { validate, effect }
        });

        let cs = self.clone();
        s.on_action(
            move |_ctx, channel: URI, a: ChatPendingMessageRemovedAction| {
                let runner = cs.runner(&channel);
                Rule {
                    validate: on_chat(move |chat, _| {
                        let Some(m) = pending_message(chat, &a.id) else {
                            return Err("no such pending message".into());
                        };
                        if pending_kind(m) != a.kind {
                            return Err("no such pending message".into());
                        }
                        if let (Some(r), PendingMessageKind::Steering) = (&runner, &a.kind) {
                            return r.withdraw_steer(&a.id);
                        }
                        Ok(())
                    }),
                    effect: None,
                }
            },
        );

        s.on_action(
            |_ctx, _channel: URI, a: ChatInputAnswerChangedAction| Rule {
                validate: on_chat(move |chat, _| {
                    if open_input(chat, &a.request_id).is_none() {
                        return Err("no such open input request".into());
                    }
                    Ok(())
                }),
                effect: None,
            },
        );

        let cs = self.clone();
        s.on_action(move |_ctx, channel: URI, a: ChatInputCompletedAction| {
            let runner = cs.runner(&channel);
            let answers: Arc<Mutex<BTreeMap<String, ChatInputAnswer>>> = Arc::default();
            let merged = answers.clone();
            let a2 = a.clone();
            let validating = runner.clone();
            let validate = on_chat(move |chat, _| {
                let (Some(request), Some(r)) = (open_input(chat, &a2.request_id), &validating)
                else {
                    return Err("no such open input request".into());
                };
                let all = merge_answers(&request.answers, &a2.answers);
                *lock(&merged) = all.clone();
                r.check_answer(&a2.request_id, &a2.response, &all)
            });
            let cs = cs.clone();
            Rule {
                validate,
                effect: Some(Arc::new(move || {
                    let Some(r) = &runner else {
                        return;
                    };
                    let answers = lock(&answers).clone();
                    if let Err(e) = r.answer(&cs.ctx, &a.request_id, &a.response, &answers) {
                        tracing::warn!(chat = %channel, request_id = %a.request_id, error = %e, "AHP answer reached no waiting question");
                    }
                })),
            }
        });

        chat_action::<ChatQueuedMessagesReorderedAction>(s);
        chat_action::<ChatDraftChangedAction>(s);
        chat_action::<ChatIsReadChangedAction>(s);
        chat_action::<ChatIsArchivedChangedAction>(s);
    }

    /// Go `withRunner`: runs effect on the chat's runner, if it still has
    /// one.
    pub(crate) fn with_runner(
        self: &Arc<Self>,
        chat: URI,
        effect: impl Fn(&Arc<ChatRunner>) + Send + Sync + 'static,
    ) -> Option<Arc<dyn Fn() + Send + Sync>> {
        let cs = self.clone();
        Some(Arc::new(move || {
            if let Some(r) = cs.runner(&chat) {
                effect(&r);
            }
        }))
    }
}

/// Go `chatAction`: accepts an action of type A on any chat.
fn chat_action<A>(s: &Server)
where
    A: crate::ahphost::protocol::ActionKind
        + serde::Serialize
        + serde::de::DeserializeOwned
        + Send
        + 'static,
{
    s.on_action(|_ctx, _channel: URI, _a: A| Rule {
        validate: on_chat(|_, _| Ok(())),
        effect: None,
    });
}

/// Go `onChat`: a Validate that runs on chat channels only.
pub(crate) fn on_chat(
    validate: impl Fn(&ChatState, &SessionState) -> Result<(), String> + Send + Sync + 'static,
) -> Option<Arc<ValidateFn>> {
    Some(Arc::new(move |ch: &dyn Channel| {
        let Some(c) = ch.as_any().and_then(|a| a.downcast_ref::<ChatChannel>()) else {
            return Err(refusal("not a chat channel"));
        };
        let chat = lock(&c.0.state);
        let owner = lock(&c.0.session.state);
        validate(&chat, &owner).map_err(refusal)
    }))
}

/// Go `onClientToolCall`: accepts an action on a running call that
/// clientID runs.
fn on_client_tool_call(
    client_id: String,
    turn_id: String,
    tool_call_id: String,
    refusal: &'static str,
) -> Option<Arc<ValidateFn>> {
    on_chat(move |chat, _| {
        let call = client_tool_call(chat, &turn_id, &tool_call_id)?;
        if !run_by(call, &client_id) {
            return Err(refusal.into());
        }
        Ok(())
    })
}

/// Go `resumable`: reports whether turnID is the latest turn, failed with
/// an error part that may be resumed, and no turn runs.
fn resumable(chat: &ChatState, turn_id: &str) -> bool {
    if chat.active_turn.is_some() {
        return false;
    }
    let Some(last) = chat.turns.last() else {
        return false;
    };
    if last.id != turn_id || last.state != TurnState::Error {
        return false;
    }
    for part in last.response_parts.iter().rev() {
        if let ResponsePart::Error(e) = part {
            return e.resumable == Some(true);
        }
    }
    false
}

pub(crate) fn pending_message<'a>(chat: &'a ChatState, id: &str) -> Option<&'a PendingMessage> {
    chat.queued_messages.iter().find(|m| m.id == id)
}

/// Go `pendingKind`: the kind of an entry — absent means queued.
fn pending_kind(m: &PendingMessage) -> PendingMessageKind {
    m.kind.clone().unwrap_or(PendingMessageKind::Queued)
}

pub(crate) fn open_input<'a>(
    chat: &'a ChatState,
    request_id: &str,
) -> Option<&'a ChatInputRequest> {
    let turn = chat.active_turn.as_ref()?;
    turn.response_parts.iter().find_map(|part| match part {
        ResponsePart::InputRequest(input)
            if input.response.is_none() && input.request.id == request_id =>
        {
            Some(&input.request)
        }
        _ => None,
    })
}

/// Go `mergeAnswers`: what the reducer keeps — drafts, overridden by the
/// final answers.
fn merge_answers(
    drafts: &BTreeMap<String, ChatInputAnswer>,
    last: &BTreeMap<String, ChatInputAnswer>,
) -> BTreeMap<String, ChatInputAnswer> {
    let mut merged = drafts.clone();
    merged.extend(last.iter().map(|(k, v)| (k.clone(), v.clone())));
    merged
}

pub(crate) fn has_turn(chat: &ChatState, id: &str) -> bool {
    chat.turns.iter().any(|t| t.id == id)
}

pub(crate) fn awaits_confirmation(chat: &ChatState, turn_id: &str, tool_call_id: &str) -> bool {
    let Some(turn) = chat.active_turn.as_ref().filter(|t| t.id == turn_id) else {
        return false;
    };
    turn.response_parts.iter().any(|part| {
        matches!(part, ResponsePart::ToolCall(tc)
            if matches!(&tc.tool_call, ToolCallState::PendingConfirmation(s) if s.tool_call_id == tool_call_id))
    })
}

/// Go `modelID`.
pub(crate) fn model_id(m: &crate::ahphost::types::Message) -> String {
    m.model.as_ref().map(|m| m.id.clone()).unwrap_or_default()
}
