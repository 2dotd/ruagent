//! Port of `pkg/chatserver/agent.go` (docker-agent, read-only): session
//! construction from OpenAI message history, the agent policy that decides
//! which agent a request runs, and the event loop that drives a runner to
//! completion.

use ruagent_core::chat::{
    ImageUrlDetail, Message as ChatMessage, MessageImageUrl, MessagePart, MessagePartType,
    MessageRole,
};
use ruagent_core::{Context, Error, Result};
use ruagent_runtime::runtime::loop_steps::{TURN_END_REASON_CANCELED, TURN_END_REASON_NORMAL};
use ruagent_runtime::runtime::{ElicitationAction, Event, ResumeRequest};
use ruagent_runtime::session::{Message as SessionMessage, Session, SharedSession};

use crate::chatserver::runtime_pool::RuntimeRunner;
use crate::chatserver::types::{
    ChatCompletionMessage, ChatCompletionUsage, ContentPart, ToolCallFunction, ToolCallReference,
};

/// Go `chatserver.agentPolicy`: decides which agent in a team is exposed by
/// the server and which one to run for a given request. Built once at
/// startup, read-only thereafter.
#[derive(Debug, Clone)]
pub struct AgentPolicy {
    /// Agent names advertised on `/v1/models`.
    pub exposed: Vec<String>,
    /// Used when the request's `model` field doesn't match any exposed
    /// agent, so clients that hard-code e.g. `"gpt-4"` don't fail.
    pub fallback: String,
}

/// Go `newAgentPolicy`. The shared loader has already validated the
/// selected fallback agent.
pub fn new_agent_policy(names: Vec<String>, selected: &str, pinned: bool) -> AgentPolicy {
    let exposed = if pinned {
        vec![selected.to_string()]
    } else {
        names
    };
    AgentPolicy {
        exposed,
        fallback: selected.to_string(),
    }
}

impl AgentPolicy {
    /// Go `pick`: honours `model` when it matches an exposed agent;
    /// otherwise silently falls back, mirroring OpenAI-compatible servers.
    pub fn pick<'a>(&'a self, model: &'a str) -> &'a str {
        if !model.is_empty() && self.exposed.iter().any(|n| n == model) {
            model
        } else {
            &self.fallback
        }
    }
}

/// Go `buildSession`: converts an OpenAI-style message history into a
/// session. System messages become system context; prior user/assistant/tool
/// turns are replayed verbatim; the latest user message becomes the prompt.
/// Tool approval is decided by the resolved server policy because this
/// endpoint has no interactive approval channel.
///
/// Returns None when the history contains no usable user message, in which
/// case the caller rejects the request.
pub fn build_session(messages: &[ChatCompletionMessage], working_dir: &str) -> Option<Session> {
    let mut sess = Session::new()
        .with_non_interactive(true)
        .with_working_dir(working_dir);

    let mut has_user = false;
    for m in messages {
        let role = m.role.trim().to_lowercase();
        if !m.parts.is_empty() && role != "system" && role != "assistant" && role != "tool" {
            // Multi-part content: route through multi_content so the
            // runtime/provider sees image parts. Only user-style messages
            // support images today.
            let parts = convert_parts(&m.parts);
            if parts.is_empty() {
                continue;
            }
            sess.add_message(multipart_user_message(&m.content, parts));
            has_user = true;
            continue;
        }

        let content = &m.content;
        if content.trim().is_empty() {
            continue;
        }
        match role.as_str() {
            "system" => {
                sess.add_message(session_msg(ChatMessage::system(content.clone())));
            }
            "assistant" => {
                sess.add_message(session_msg(ChatMessage::assistant(content.clone())));
            }
            "tool" => {
                sess.add_message(session_msg(ChatMessage {
                    role: MessageRole::Tool,
                    content: content.clone(),
                    tool_call_id: m.tool_call_id.clone(),
                    ..Default::default()
                }));
            }
            // user, developer, or any other role: feed it to the agent as
            // user input rather than rejecting the request.
            _ => {
                sess.add_message(session_msg(ChatMessage::user(content.clone())));
                has_user = true;
            }
        }
    }

    if !has_user {
        return None;
    }
    Some(sess)
}

/// Go `multipartUserMessage`.
fn multipart_user_message(content: &str, parts: Vec<MessagePart>) -> SessionMessage {
    session_msg(ChatMessage {
        role: MessageRole::User,
        content: content.to_string(),
        multi_content: parts,
        ..Default::default()
    })
}

/// Wraps a chat message into the session-level envelope `add_message`
/// expects (Go: `&session.Message{Message: chat.Message{...}}`).
fn session_msg(msg: ChatMessage) -> SessionMessage {
    SessionMessage {
        message: msg,
        ..Default::default()
    }
}

/// Go `convertParts`: maps the chatserver wire shape to
/// [`MessagePart`] so images and (future) other typed parts reach the
/// runtime intact. Unknown part types are dropped; an empty result tells
/// the caller to skip the message entirely.
pub fn convert_parts(in_parts: &[ContentPart]) -> Vec<MessagePart> {
    let mut out = Vec::with_capacity(in_parts.len());
    for p in in_parts {
        match p.kind.as_str() {
            "text" => {
                if p.text.trim().is_empty() {
                    continue;
                }
                out.push(MessagePart {
                    kind: Some(MessagePartType::Text),
                    text: p.text.clone(),
                    image_url: None,
                    file: None,
                    document: None,
                });
            }
            "image_url" => {
                let Some(url) = p.image_url.as_ref().filter(|u| !u.url.is_empty()) else {
                    continue;
                };
                out.push(MessagePart {
                    kind: Some(MessagePartType::ImageUrl),
                    text: String::new(),
                    image_url: Some(MessageImageUrl {
                        url: url.url.clone(),
                        detail: parse_image_url_detail(&url.detail),
                    }),
                    file: None,
                    document: None,
                });
            }
            _ => {}
        }
    }
    out
}

/// Go casts the detail string verbatim onto `chat.ImageURLDetail`. Rust's
/// enum can only hold the three valid values, so unrecognised details drop
/// to None rather than travelling to the provider malformed.
fn parse_image_url_detail(s: &str) -> Option<ImageUrlDetail> {
    match s.to_lowercase().as_str() {
        "high" => Some(ImageUrlDetail::High),
        "low" => Some(ImageUrlDetail::Low),
        "auto" => Some(ImageUrlDetail::Auto),
        _ => None,
    }
}

/// Go `appendLatestUser`: walks `msgs` from the end and appends only the
/// last user-role message into `sess`. Used by conversation continuation,
/// where the session already contains the full prior history. Returns true
/// when a user message was found and appended.
pub fn append_latest_user(sess: &mut Session, msgs: &[ChatCompletionMessage]) -> bool {
    for m in msgs.iter().rev() {
        let role = m.role.trim().to_lowercase();
        // Treat any non-system/assistant/tool role as user (matches
        // buildSession's policy).
        if role == "system" || role == "assistant" || role == "tool" {
            continue;
        }
        let parts = convert_parts(&m.parts);
        if !parts.is_empty() {
            sess.add_message(multipart_user_message(&m.content, parts));
            return true;
        }
        if m.content.trim().is_empty() {
            continue;
        }
        sess.add_message(session_msg(ChatMessage::user(m.content.clone())));
        return true;
    }
    false
}

/// Go `agentEmit`: the side-effect callbacks invoked by
/// [`run_agent_loop`]. All callbacks are optional; None means "ignore this
/// kind of event".
#[derive(Default)]
pub struct AgentEmit {
    /// Fires for every assistant text delta from the model.
    pub on_content: Option<Box<dyn FnMut(String) + Send>>,
    /// Fires when the agent dispatches a tool, once per tool, with the
    /// tool already populated with its arguments.
    pub on_tool_call: Option<Box<dyn FnMut(ToolCallReference) + Send>>,
}

/// Go `errors.Join` over the run's ErrorEvents plus the completion error.
/// Display joins each message with a newline, matching `errors.Join`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopError {
    pub messages: Vec<String>,
}

impl std::fmt::Display for LoopError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, m) in self.messages.iter().enumerate() {
            if i > 0 {
                f.write_str("\n")?;
            }
            f.write_str(m)?;
        }
        Ok(())
    }
}

impl std::error::Error for LoopError {}

impl From<LoopError> for Error {
    fn from(e: LoopError) -> Self {
        Error::Other(e.into())
    }
}

/// Go `runAgentLoop`: drives the runner to completion, forwarding events to
/// the supplied callbacks.
///
/// The session is built with `non_interactive=true` and a resolved safety
/// policy. The defensive handler cases below keep the request from hanging
/// if those settings ever drift. Elicitation is the exception — the runtime
/// always blocks until we respond, so its case is required for correctness.
///
/// All Error events seen in the run are joined into the returned error,
/// along with cancellation at the root's stop event (or stream close if no
/// stop arrives). The loop keeps draining until the stream closes so
/// cleanup finishes before reuse.
pub async fn run_agent_loop(
    ctx: &Context,
    rt: &dyn RuntimeRunner,
    sess: &SharedSession,
    mut emit: AgentEmit,
) -> Result<()> {
    let mut run_errs: Vec<String> = Vec::new();
    let mut completion_err: Option<String> = None;
    let mut stopped = false;
    let mut tool_index = 0usize;

    let mut rx = rt.run_stream(ctx, sess.clone());
    while let Some(ev) = rx.recv().await {
        match ev {
            Event::AgentChoice { content, .. } => {
                if let Some(f) = emit.on_content.as_mut() {
                    f(content);
                }
            }
            Event::ToolCall { tool_call, .. } => {
                if let Some(f) = emit.on_tool_call.as_mut() {
                    f(ToolCallReference {
                        index: tool_index,
                        id: tool_call.id.clone(),
                        kind: tool_call.kind.clone(),
                        function: ToolCallFunction {
                            name: tool_call.function.name.clone(),
                            arguments: tool_call.function.arguments.clone(),
                        },
                    });
                    tool_index += 1;
                }
            }
            Event::ToolCallConfirmation { .. } => {
                // Defensive: the resolved policy normally handles tool
                // approval before this point.
                rt.resume(ctx, ResumeRequest::approve());
            }
            Event::ElicitationRequest { elicitation_id, .. } => {
                // Required: the runtime blocks until we respond,
                // regardless of non_interactive. Decline so the tool call
                // fails fast.
                let _ = rt.resume_elicitation(
                    ctx,
                    ElicitationAction::Decline,
                    serde_json::Map::new(),
                    Some(elicitation_id.as_str()),
                );
            }
            Event::MaxIterationsReached { .. } => {
                // Defensive: in non-interactive mode the runtime already
                // stops on its own and this Resume is dropped.
                rt.resume(ctx, ResumeRequest::reject(""));
            }
            Event::Error { error, .. } => run_errs.push(error),
            Event::StreamStopped {
                session_id, reason, ..
            } => {
                if session_id != sess.read().unwrap().id {
                    continue;
                }
                stopped = true;
                // Go: `completionErr = ctx.Err()` — the baseline is the
                // context's error, if any.
                completion_err = ctx_cancelled(ctx);
                match reason.as_str() {
                    TURN_END_REASON_NORMAL => completion_err = None,
                    // Go forces context.Canceled here even when the
                    // context is still live: a "canceled" stop reason
                    // is itself the failure signal.
                    TURN_END_REASON_CANCELED if completion_err.is_none() => {
                        completion_err = Some("context canceled".into());
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    // Cancellation during cleanup must not undo an already completed turn.
    if !stopped {
        completion_err = ctx_cancelled(ctx);
    }

    let mut messages = run_errs;
    if let Some(e) = completion_err {
        messages.push(e);
    }
    if messages.is_empty() {
        Ok(())
    } else {
        Err(Error::Other(LoopError { messages }.into()))
    }
}

/// Go `ctx.Err()` mapped onto the cancellation-only Rust [`Context`].
fn ctx_cancelled(ctx: &Context) -> Option<String> {
    if ctx.is_cancelled() {
        Some("context canceled".into())
    } else {
        None
    }
}

/// Go `sessionUsage`: approximate token usage from a completed session.
/// Always Some — Go returns a non-nil pointer unconditionally.
pub fn session_usage(sess: &SharedSession) -> ChatCompletionUsage {
    let s = sess.read().unwrap();
    ChatCompletionUsage {
        prompt_tokens: s.input_tokens,
        completion_tokens: s.output_tokens,
        total_tokens: s.input_tokens + s.output_tokens,
    }
}
