//! Port of `pkg/ahphost/chats/inputneeded.go`.

use crate::ahphost::types::{
    ChatState, ResponsePart, SessionChatInputRequest, SessionInputRequest, SessionInputRequestKind,
    SessionToolClientExecutionRequest, SessionToolConfirmationRequest, ToolCallConfirmationState,
    ToolCallContributor, ToolCallState,
};

/// Go `inputNeeded`: lists what a chat's active turn waits for from the
/// user — unanswered questions and tool calls awaiting confirmation.
pub(crate) fn input_needed(chat: &ChatState) -> Vec<SessionInputRequest> {
    let Some(turn) = &chat.active_turn else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for part in &turn.response_parts {
        match part {
            ResponsePart::InputRequest(p) if p.response.is_none() => {
                out.push(SessionInputRequest::ChatInput(SessionChatInputRequest {
                    id: format!("{}#{}", chat.resource, p.request.id),
                    chat: chat.resource.clone(),
                    kind: SessionInputRequestKind::ChatInput,
                    request: p.request.clone(),
                }));
            }
            ResponsePart::ToolCall(p) => {
                if let ToolCallState::Running(running) = &p.tool_call {
                    if let Some(ToolCallContributor::Client(c)) = &running.contributor {
                        out.push(SessionInputRequest::ToolClientExecution(
                            SessionToolClientExecutionRequest {
                                id: format!("{}#{}", chat.resource, running.tool_call_id),
                                chat: chat.resource.clone(),
                                kind: SessionInputRequestKind::ToolClientExecution,
                                turn_id: turn.id.clone(),
                                client_id: c.client_id.clone(),
                                tool_call: running.clone(),
                            },
                        ));
                    }
                    continue;
                }
                let (confirmation, tool_call_id) = match &p.tool_call {
                    ToolCallState::PendingConfirmation(tc) => (
                        ToolCallConfirmationState::PendingConfirmation(tc.clone()),
                        tc.tool_call_id.clone(),
                    ),
                    ToolCallState::PendingResultConfirmation(tc) => (
                        ToolCallConfirmationState::PendingResultConfirmation(tc.clone()),
                        tc.tool_call_id.clone(),
                    ),
                    _ => continue,
                };
                out.push(SessionInputRequest::ToolConfirmation(
                    SessionToolConfirmationRequest {
                        id: format!("{}#{}", chat.resource, tool_call_id),
                        chat: chat.resource.clone(),
                        kind: SessionInputRequestKind::ToolConfirmation,
                        turn_id: turn.id.clone(),
                        tool_call: confirmation,
                    },
                ));
            }
            _ => {}
        }
    }
    out
}

/// Go `inputNeededID`.
pub(crate) fn input_needed_id(r: &SessionInputRequest) -> Option<String> {
    match r {
        SessionInputRequest::ChatInput(v) => Some(v.id.clone()),
        SessionInputRequest::ToolConfirmation(v) => Some(v.id.clone()),
        SessionInputRequest::ToolClientExecution(v) => Some(v.id.clone()),
        SessionInputRequest::ToolAuthentication(v) => Some(v.id.clone()),
        SessionInputRequest::Unknown(_) => None,
    }
}
