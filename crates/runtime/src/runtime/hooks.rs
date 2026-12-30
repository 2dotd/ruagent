//! Seam onto `pkg/hooks` for the runtime (Go `toolexec.HookDispatcher` and
//! the `execute*Hooks` helpers in `pkg/runtime/hooks.go`).
//!
//! `crates/hooks` is being written in parallel; until it is wired, the
//! runtime depends only on this small trait. The adapter over
//! `ruagent_hooks::Executor` implements [`HookDispatcher`]. Event names and
//! field names match Go `hooks.EventType` / `hooks.Input`.

use async_trait::async_trait;
use ruagent_core::Context;
use serde_json::{Map, Value};

use crate::agent::Agent;

pub const EVENT_PRE_TOOL_USE: &str = "pre_tool_use";
pub const EVENT_POST_TOOL_USE: &str = "post_tool_use";
pub const EVENT_TOOL_GUARD: &str = "tool_guard";
pub const EVENT_PERMISSION_REQUEST: &str = "permission_request";
pub const EVENT_SESSION_START: &str = "session_start";
pub const EVENT_USER_PROMPT_SUBMIT: &str = "user_prompt_submit";
pub const EVENT_USER_FOLLOWUP_SUBMIT: &str = "user_followup_submit";
pub const EVENT_TURN_START: &str = "turn_start";
pub const EVENT_TURN_END: &str = "turn_end";
pub const EVENT_BEFORE_LLM_CALL: &str = "before_llm_call";
pub const EVENT_AFTER_LLM_CALL: &str = "after_llm_call";
pub const EVENT_SESSION_END: &str = "session_end";
pub const EVENT_PRE_COMPACT: &str = "pre_compact";
pub const EVENT_ON_USER_INPUT: &str = "on_user_input";
pub const EVENT_STOP: &str = "stop";
pub const EVENT_ON_ERROR: &str = "on_error";
pub const EVENT_ON_MAX_ITERATIONS: &str = "on_max_iterations";
pub const EVENT_ON_AGENT_SWITCH: &str = "on_agent_switch";
pub const EVENT_BEFORE_AGENT_RUN: &str = "before_agent_run";
pub const EVENT_AFTER_AGENT_COMPLETE: &str = "after_agent_complete";
pub const EVENT_PROMPT_FILE_GUARD: &str = "prompt_file_guard";
pub const EVENT_SKILL_CONTENT_GUARD: &str = "skill_content_guard";
pub const EVENT_SUBAGENT_STOP: &str = "subagent_stop";
pub const EVENT_ON_SESSION_RESUME: &str = "on_session_resume";
pub const EVENT_ON_TOOL_APPROVAL_DECISION: &str = "on_tool_approval_decision";
pub const EVENT_BEFORE_COMPACTION: &str = "before_compaction";
pub const EVENT_NOTIFICATION: &str = "notification";
pub const EVENT_AFTER_COMPACTION: &str = "after_compaction";
pub const EVENT_TOOL_INPUT_TRANSFORM: &str = "tool_input_transform";
pub const EVENT_TOOL_RESPONSE_TRANSFORM: &str = "tool_response_transform";
/// Go `hooks.EventPreToolUsePreYolo`: runtime-internal lane of pre_tool_use;
/// hooks on it see `pre_tool_use` as their event name. Not configurable.
pub const EVENT_PRE_TOOL_USE_PRE_YOLO: &str = "pre_tool_use_pre_yolo";

/// Go `hooks.Decision` (empty = no opinion).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Decision {
    #[default]
    None,
    Allow,
    Ask,
    Deny,
}

/// The subset of Go `hooks.Input` the runtime fills.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Input {
    pub session_id: String,
    pub agent_name: String,
    pub tool_name: String,
    pub tool_use_id: String,
    pub tool_input: Option<Map<String, Value>>,
    pub tool_response: String,
    pub tool_error: bool,
    pub safety_policy: String,
    pub prompt: String,
    pub stop_response: String,
    pub reason: String,
    pub source: String,
    pub model_id: String,
    pub iteration: i32,
    pub error_message: String,
    pub decision: String,
    pub decision_source: String,
    /// Go `hooks.Input.SafetyLabel` (on_tool_approval_decision contract).
    pub safety_label: String,
    /// Go `hooks.Input.ToolCategory` (tool_transform / guard lanes).
    pub tool_category: String,
    /// Go `hooks.Input.ToolResultMeta` (post_tool_use / tool_response_transform).
    pub tool_result_meta: Option<Value>,
    /// Go `hooks.Input.ToolDocuments` (post_tool_use / tool_response_transform).
    pub tool_documents: Vec<ruagent_core::tools::DocumentContent>,
    /// Go `hooks.Input.ToolInputHidden`: events carry no hook text when the
    /// call's input is hidden (nested todo transforms).
    pub tool_input_hidden: bool,
    /// Go `hooks.Input.NotificationLevel` / `NotificationMessage`
    /// (`notification` events; `on_error` fills these from `error_message`).
    pub notification_level: String,
    pub notification_message: String,
    /// Go `hooks.Input` routing fields (before_agent_run /
    /// after_agent_complete).
    pub invocation_id: String,
    pub step_id: String,
    pub task_input: String,
    pub previous_output: String,
    pub output: String,
    pub conversation: Vec<ruagent_hooks::ConversationMessage>,
    /// Go `Messages`: the outgoing conversation (before_llm_call only).
    pub messages: Vec<ruagent_core::chat::Message>,
    /// Go `Skill` (skill_content_guard).
    pub skill: Option<ruagent_core::tools::SkillContent>,
    /// Go `ParentSessionID` (subagent_stop).
    pub parent_session_id: String,
    /// Go `PromptFile` (prompt_file_guard).
    pub prompt_file: Option<ruagent_hooks::PromptFile>,
    /// Go `FromAgent` / `ToAgent` / `AgentSwitchKind` (on_agent_switch).
    pub from_agent: String,
    pub to_agent: String,
    pub agent_switch_kind: String,
    /// Go `FromAgentModels` (on_agent_switch).
    pub from_agent_models: Vec<ruagent_hooks::ModelEndpoint>,
    /// Go `LastUserMessage` (stop / after_llm_call).
    pub last_user_message: String,
    /// Go `SteeringMessages` (user_steering_messages_submit).
    pub steering_messages: Vec<String>,
    /// Go `Usage` / `Cost` (after_llm_call); `Some(0.0)` is a priced free call.
    pub usage: Option<ruagent_core::chat::Usage>,
    pub cost: Option<f64>,
    /// Go compaction fields (before_compaction / after_compaction).
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub context_limit: i64,
    pub compaction_reason: String,
    pub summary: String,
    /// Go `PreviousMaxIterations` / `NewMaxIterations` (on_session_resume).
    pub previous_max_iterations: i64,
    pub new_max_iterations: i64,
}

/// The subset of Go `hooks.Result` the runtime reads.
#[derive(Debug, Clone, PartialEq)]
pub struct HookResult {
    /// False means a blocking verdict (deny / continue=false / exit 2).
    pub allowed: bool,
    pub permission_allowed: bool,
    pub message: String,
    pub decision: Decision,
    pub decision_reason: String,
    pub modified_input: Option<Map<String, Value>>,
    pub additional_context: String,
    pub summary: String,
    /// Go `Result.UpdatedToolResponse`: `Some("")` clears the output.
    pub updated_tool_response: Option<String>,
    /// Go `Result.UpdatedToolResultMeta`: `Some(Value::Null)` clears metadata.
    pub updated_tool_result_meta: Option<Value>,
    /// Go `Result.UpdatedToolDocuments`: inline document attachments.
    pub updated_tool_documents: Option<Vec<ruagent_core::tools::DocumentContent>>,
    /// Go `Result.Metadata`: key/value annotations merged onto the tool's own
    /// metadata for the confirmation event.
    pub metadata: Option<std::collections::BTreeMap<String, String>>,
    /// Go `Result.ExitCode`: worst exit code (0 success, 2 blocking, -1 exec
    /// failure). Only meaningful with `allowed == false`.
    pub exit_code: i32,
    /// Go `Result.Transition`: a control hook's route request.
    pub transition: Option<ruagent_hooks::Transition>,
    /// Go `Result.InstructionContext`: the instruction sources hooks
    /// reported (prompt files, dynamic context).
    pub instruction_context: Vec<ruagent_hooks::InstructionContext>,
    /// Go `Result.UpdatedMessages`: a before_llm_call rewrite of the
    /// outgoing messages (e.g. the redact_secrets builtin).
    pub updated_messages: Option<Vec<ruagent_core::chat::Message>>,
    /// Commands of the builtin hooks that failed (Go `Result.FailedHooks`,
    /// builtin entries only).
    pub failed_builtins: Vec<String>,
}

impl Default for HookResult {
    fn default() -> Self {
        Self {
            allowed: true,
            permission_allowed: false,
            message: String::new(),
            decision: Decision::None,
            decision_reason: String::new(),
            modified_input: None,
            additional_context: String::new(),
            summary: String::new(),
            updated_tool_response: None,
            updated_tool_result_meta: None,
            updated_tool_documents: None,
            metadata: None,
            exit_code: 0,
            transition: None,
            instruction_context: Vec::new(),
            updated_messages: None,
            failed_builtins: Vec::new(),
        }
    }
}

/// Go `toolexec.HookDispatcher` widened to the lifecycle events. `None`
/// means no hook is configured for the event.
#[async_trait]
pub trait HookDispatcher: Send + Sync {
    async fn dispatch(
        &self,
        ctx: &Context,
        agent: &Agent,
        event: &str,
        input: Input,
    ) -> Option<HookResult>;

    /// Go `hooks.Executor.Has` for `agent`'s executor: whether any hook is
    /// configured for `event`. Dispatchers that cannot tell report `false`.
    fn has(&self, _agent: &Agent, _event: &str) -> bool {
        false
    }
}

// --- Go pkg/runtime/hooks.go: the LocalRuntime `execute*Hooks` helpers ---

use ruagent_core::chat::{Message as ChatMessage, MessagePartType};
use ruagent_hooks::InstructionContext;

use super::local::LocalRuntime;
use super::prompt_file_guard::observe_prompt_sources;
use crate::session::SharedSession;
use crate::session::instruction_context::InstructionSource;

pub const EVENT_USER_STEERING_MESSAGES_SUBMIT: &str = "user_steering_messages_submit";

/// Go `agentSwitchKind*`.
pub const AGENT_SWITCH_KIND_TRANSFER_TASK: &str = "transfer_task";
pub const AGENT_SWITCH_KIND_TRANSFER_TASK_RETURN: &str = "transfer_task_return";
pub const AGENT_SWITCH_KIND_HANDOFF: &str = "handoff";

/// Go `contextMessages`: a hook's AdditionalContext as one transient system
/// message; empty for no result or no context.
pub(crate) fn context_messages(r: &Option<HookResult>) -> Vec<ChatMessage> {
    match r {
        Some(r) => {
            let ctx = super::hooks_executor::unfolded_additional_context(r);
            if ctx.is_empty() {
                Vec::new()
            } else {
                vec![ChatMessage::system(ctx)]
            }
        }
        None => Vec::new(),
    }
}

/// Go `instructionObservation`: a context hook's transient messages plus the
/// instruction sources it reported.
#[derive(Debug, Clone, Default)]
pub(crate) struct InstructionObservation {
    pub messages: Vec<ChatMessage>,
    pub sources: Vec<InstructionContext>,
}

impl InstructionObservation {
    /// Go `legacyMessages`: without cache-stable prompts, reported sources
    /// reach the model as extra system messages.
    pub fn legacy_messages(&self) -> Vec<ChatMessage> {
        let mut messages = self.messages.clone();
        for source in &self.sources {
            if source.unavailable
                || source.removed
                || source.set_marker
                || source.content.trim().is_empty()
            {
                continue;
            }
            messages.push(ChatMessage::system(&source.content));
        }
        messages
    }
}

/// Go `observeInstructions`.
pub(crate) fn observe_instructions(r: &Option<HookResult>, guard: bool) -> InstructionObservation {
    InstructionObservation {
        messages: context_messages(r),
        sources: observe_prompt_sources(r, guard),
    }
}

/// Go `observeInstructions` source conversion (hooks → session source).
pub(crate) fn session_instruction_source(source: &InstructionContext) -> InstructionSource {
    InstructionSource {
        key: source.key.clone(),
        path: source.path.clone(),
        group: source.group.clone(),
        label: source.label.clone(),
        content: source.content.clone(),
        changed_content: source.changed_content.clone(),
        removed_content: source.removed_content.clone(),
        removed: source.removed,
        available: !source.unavailable,
        complete_group: source.complete_group,
        set_marker: source.set_marker,
    }
}

/// Go `instructionSource`: joins the non-blank message contents; an empty
/// join marks the source removed.
pub(crate) fn instruction_source(
    key: &str,
    label: &str,
    messages: &[ChatMessage],
) -> InstructionSource {
    let content = messages
        .iter()
        .filter(|m| !m.content.trim().is_empty())
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    InstructionSource {
        key: key.into(),
        label: label.into(),
        removed: content.is_empty(),
        content,
        available: true,
        ..Default::default()
    }
}

/// Go `instructionSources`.
pub(crate) fn instruction_sources(
    session_start: &[ChatMessage],
    user_prompt: &[ChatMessage],
    turn_start: &InstructionObservation,
    additional: &[InstructionContext],
) -> Vec<InstructionSource> {
    let mut sources = vec![
        instruction_source("hooks/session-start", "environment context", session_start),
        instruction_source("hooks/user-prompt", "user-request context", user_prompt),
        instruction_source("hooks/turn-start", "dynamic context", &turn_start.messages),
    ];
    sources.extend(additional.iter().map(session_instruction_source));
    sources.extend(turn_start.sources.iter().map(session_instruction_source));
    sources
}

/// Go `submissionResult`: `(stop, message, context messages)`.
pub(crate) fn submission_result(r: &Option<HookResult>) -> (bool, String, Vec<ChatMessage>) {
    match r {
        None => (false, String::new(), Vec::new()),
        Some(r) if !r.allowed => (true, r.message.clone(), Vec::new()),
        Some(_) => (false, String::new(), context_messages(r)),
    }
}

/// Go `promptHookContext`: marks `ctx` when the hook input holds document
/// text, so a model hook rendering it keeps it out of the provider's
/// request log.
pub fn prompt_hook_context(ctx: &Context, attached: bool) -> Context {
    if attached {
        ruagent_platform::attachment::with_plain_text(ctx)
    } else {
        ctx.clone()
    }
}

/// Go `promptText`: the user text as the model reads it. A message with
/// parts reaches the model through them only, inline text documents
/// included; the flag reports document text.
pub fn prompt_text(content: &str, parts: &[ruagent_core::chat::MessagePart]) -> (String, bool) {
    if parts.is_empty() {
        return (content.to_string(), false);
    }
    let mut texts = Vec::new();
    let mut attached = false;
    if !parts.iter().any(|p| p.kind == Some(MessagePartType::Text)) && !content.is_empty() {
        texts.push(content.to_string());
    }
    for p in parts {
        match p.kind {
            Some(MessagePartType::Text) => texts.push(p.text.clone()),
            Some(MessagePartType::Document) => {
                if let Some(doc) = &p.document {
                    if !doc.source.inline_text.is_empty() {
                        texts.push(doc.source.inline_text.clone());
                        attached = true;
                    }
                }
            }
            _ => {}
        }
    }
    (texts.join("\n"), attached)
}

impl LocalRuntime {
    fn session_id_of(sess: &SharedSession) -> String {
        sess.read().unwrap().id.clone()
    }

    fn hook_wired(&self, a: &Agent, event: &str) -> bool {
        self.inner.hooks.as_ref().is_some_and(|h| h.has(a, event))
    }

    /// Go `executeSessionStartHooks`: its context feeds the instruction
    /// snapshot rather than the visible transcript.
    pub(crate) async fn execute_session_start_hooks(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
    ) -> InstructionObservation {
        let r = self
            .dispatch_hook(
                ctx,
                a,
                EVENT_SESSION_START,
                Input {
                    session_id: Self::session_id_of(sess),
                    source: "startup".into(),
                    ..Default::default()
                },
            )
            .await;
        observe_instructions(&r, self.has_prompt_file_guard(a))
    }

    /// Go `executeTurnStartHooks`: recomputed every turn so date and
    /// prompt-file changes are detected without rewriting the prefix.
    pub(crate) async fn execute_turn_start_hooks(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
    ) -> InstructionObservation {
        let r = self
            .dispatch_hook(
                ctx,
                a,
                EVENT_TURN_START,
                Input {
                    session_id: Self::session_id_of(sess),
                    ..Default::default()
                },
            )
            .await;
        observe_instructions(&r, self.has_prompt_file_guard(a))
    }

    /// Go `executeTurnEndHooks`: observational, once per turn.
    pub(crate) async fn execute_turn_end_hooks(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        reason: &str,
    ) {
        self.dispatch_hook(
            ctx,
            a,
            EVENT_TURN_END,
            Input {
                session_id: Self::session_id_of(sess),
                agent_name: a.name().into(),
                reason: reason.into(),
                ..Default::default()
            },
        )
        .await;
    }

    /// Go `executeSessionEndHooks`.
    pub(crate) async fn execute_session_end_hooks(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
    ) {
        self.dispatch_hook(
            ctx,
            a,
            EVENT_SESSION_END,
            Input {
                session_id: Self::session_id_of(sess),
                reason: "stream_ended".into(),
                ..Default::default()
            },
        )
        .await;
    }

    /// Go `notify`: the shared (level, message) dispatch for notification,
    /// on_error and on_max_iterations; results are not honoured.
    pub(crate) async fn notify(
        &self,
        ctx: &Context,
        a: &Agent,
        event: &str,
        session_id: &str,
        level: &str,
        message: &str,
    ) {
        self.dispatch_hook(
            ctx,
            a,
            event,
            Input {
                session_id: session_id.into(),
                notification_level: level.into(),
                notification_message: message.into(),
                ..Default::default()
            },
        )
        .await;
    }

    /// Go `notifyMaxIterations`: notification(warning) + on_max_iterations.
    pub(crate) async fn notify_max_iterations(
        &self,
        ctx: &Context,
        a: &Agent,
        session_id: &str,
        message: &str,
    ) {
        self.notify(ctx, a, EVENT_NOTIFICATION, session_id, "warning", message)
            .await;
        self.notify(
            ctx,
            a,
            EVENT_ON_MAX_ITERATIONS,
            session_id,
            "warning",
            message,
        )
        .await;
    }

    /// Go `executeOnAgentSwitchHooks`.
    pub(crate) async fn execute_on_agent_switch_hooks(
        &self,
        ctx: &Context,
        a: &Agent,
        session_id: &str,
        from_agent: &str,
        to_agent: &str,
        kind: &str,
    ) {
        // Go skips dispatch without a wired hook; the seam's `has` may not
        // know, so only the model snapshot is skipped.
        let from_agent_models = if self.hook_wired(a, EVENT_ON_AGENT_SWITCH) {
            self.previous_agent_models(from_agent)
        } else {
            Vec::new()
        };
        self.dispatch_hook(
            ctx,
            a,
            EVENT_ON_AGENT_SWITCH,
            Input {
                session_id: session_id.into(),
                from_agent: from_agent.into(),
                to_agent: to_agent.into(),
                agent_switch_kind: kind.into(),
                from_agent_models,
                ..Default::default()
            },
        )
        .await;
    }

    /// Go `fromAgentModels`. Deviation: core providers expose only their
    /// model ID, so `base_url` / `unload_api` stay empty.
    pub(crate) fn previous_agent_models(
        &self,
        from_agent: &str,
    ) -> Vec<ruagent_hooks::ModelEndpoint> {
        if from_agent.is_empty() {
            return Vec::new();
        }
        let from = match self.team().agent(from_agent) {
            Ok(a) => a,
            Err(e) => {
                tracing::debug!(agent = from_agent, error = %e, "on_agent_switch: from-agent lookup failed");
                return Vec::new();
            }
        };
        from.configured_models()
            .iter()
            .map(|p| {
                let id = p.id();
                ruagent_hooks::ModelEndpoint {
                    provider: id.provider.clone(),
                    model: id.model.clone(),
                    ..Default::default()
                }
            })
            .collect()
    }

    /// Go `executeOnSessionResumeHooks`: the user approved continuing past
    /// max_iterations.
    pub(crate) async fn execute_on_session_resume_hooks(
        &self,
        ctx: &Context,
        a: &Agent,
        session_id: &str,
        prev_max: i32,
        new_max: i32,
    ) {
        self.dispatch_hook(
            ctx,
            a,
            EVENT_ON_SESSION_RESUME,
            Input {
                session_id: session_id.into(),
                previous_max_iterations: prev_max.into(),
                new_max_iterations: new_max.into(),
                ..Default::default()
            },
        )
        .await;
    }

    /// Go `executeBeforeLLMCallHooks`: `(stop, message, rewritten)`.
    pub(crate) async fn execute_before_llm_call_hooks(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        model_id: &str,
        iteration: i32,
        messages: &[ChatMessage],
    ) -> (bool, String, Option<Vec<ChatMessage>>) {
        // Go returns early without a wired hook; the seam's `has` may not
        // know (default false), so only the conversation copy is skipped.
        let carries_messages = self.hook_wired(a, EVENT_BEFORE_LLM_CALL);
        let r = self
            .dispatch_hook(
                ctx,
                a,
                EVENT_BEFORE_LLM_CALL,
                Input {
                    session_id: Self::session_id_of(sess),
                    agent_name: a.name().into(),
                    model_id: model_id.into(),
                    iteration,
                    messages: if carries_messages {
                        messages.to_vec()
                    } else {
                        Vec::new()
                    },
                    ..Default::default()
                },
            )
            .await;
        match r {
            None => (false, String::new(), None),
            Some(r) if !r.allowed => (true, r.message, None),
            Some(r) => (false, String::new(), r.updated_messages),
        }
    }

    /// Go `executeAfterLLMCallHooks`: per-call usage and cost ride along so
    /// cost ledgers can work from the payload alone.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_after_llm_call_hooks(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        model_id: &str,
        response: &str,
        usage: Option<&ruagent_core::chat::Usage>,
        cost: Option<f64>,
    ) {
        let (sid, last_user) = {
            let s = sess.read().unwrap();
            (s.id.clone(), s.get_last_user_message_content())
        };
        self.dispatch_hook(
            ctx,
            a,
            EVENT_AFTER_LLM_CALL,
            Input {
                session_id: sid,
                agent_name: a.name().into(),
                model_id: model_id.into(),
                stop_response: response.into(),
                last_user_message: last_user,
                usage: usage.cloned(),
                cost,
                ..Default::default()
            },
        )
        .await;
    }

    /// Go `executeOnUserInputHooks`: the runtime is about to wait for the user.
    pub(crate) async fn execute_on_user_input_hooks(
        &self,
        ctx: &Context,
        a: &Agent,
        session_id: &str,
        log_context: &str,
    ) {
        tracing::debug!(context = log_context, "Executing on-user-input hooks");
        self.dispatch_hook(
            ctx,
            a,
            EVENT_ON_USER_INPUT,
            Input {
                session_id: session_id.into(),
                reason: log_context.into(),
                ..Default::default()
            },
        )
        .await;
    }

    /// Go `executeBeforeCompactionHooks`: may veto or supply a summary.
    pub(crate) async fn execute_before_compaction_hooks(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        reason: &str,
        context_limit: i64,
    ) -> Option<HookResult> {
        let (sid, (input_tokens, output_tokens)) = {
            let s = sess.read().unwrap();
            (s.id.clone(), s.usage())
        };
        self.dispatch_hook(
            ctx,
            a,
            EVENT_BEFORE_COMPACTION,
            Input {
                session_id: sid,
                reason: reason.into(),
                input_tokens,
                output_tokens,
                context_limit,
                compaction_reason: reason.into(),
                ..Default::default()
            },
        )
        .await
    }

    /// Go `executeAfterCompactionHooks`: carries the pre-compaction counts.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_after_compaction_hooks(
        &self,
        ctx: &Context,
        session_id: &str,
        a: &Agent,
        reason: &str,
        context_limit: i64,
        pre_input_tokens: i64,
        pre_output_tokens: i64,
        summary: &str,
    ) {
        self.dispatch_hook(
            ctx,
            a,
            EVENT_AFTER_COMPACTION,
            Input {
                session_id: session_id.into(),
                reason: reason.into(),
                input_tokens: pre_input_tokens,
                output_tokens: pre_output_tokens,
                context_limit,
                compaction_reason: reason.into(),
                summary: summary.into(),
                ..Default::default()
            },
        )
        .await;
    }

    /// Go `executeUserPromptSubmitHooks`; the raw result is returned too so
    /// the caller can read prompt-file sources.
    pub(crate) async fn execute_user_prompt_submit_hooks(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        prompt: &str,
    ) -> (Option<HookResult>, (bool, String, Vec<ChatMessage>)) {
        let r = self
            .dispatch_hook(
                ctx,
                a,
                EVENT_USER_PROMPT_SUBMIT,
                Input {
                    session_id: Self::session_id_of(sess),
                    prompt: prompt.into(),
                    ..Default::default()
                },
            )
            .await;
        let out = submission_result(&r);
        (r, out)
    }

    /// Go `executeUserSteeringMessagesSubmitHooks`.
    pub(crate) async fn execute_user_steering_messages_submit_hooks(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        steering_messages: Vec<String>,
    ) -> (bool, String, Vec<ChatMessage>) {
        let r = self
            .dispatch_hook(
                ctx,
                a,
                EVENT_USER_STEERING_MESSAGES_SUBMIT,
                Input {
                    session_id: Self::session_id_of(sess),
                    prompt: steering_messages.join("\n"),
                    steering_messages,
                    ..Default::default()
                },
            )
            .await;
        submission_result(&r)
    }

    /// Go `executeUserFollowupSubmitHooks`.
    pub(crate) async fn execute_user_followup_submit_hooks(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        prompt: &str,
    ) -> (bool, String, Vec<ChatMessage>) {
        let r = self
            .dispatch_hook(
                ctx,
                a,
                EVENT_USER_FOLLOWUP_SUBMIT,
                Input {
                    session_id: Self::session_id_of(sess),
                    prompt: prompt.into(),
                    ..Default::default()
                },
            )
            .await;
        submission_result(&r)
    }

    /// Go `executePreCompactHooks`: `(skip, message, additional prompt)`.
    pub(crate) async fn execute_pre_compact_hooks(
        &self,
        ctx: &Context,
        session_id: &str,
        a: &Agent,
        source: &str,
    ) -> (bool, String, String) {
        let r = self
            .dispatch_hook(
                ctx,
                a,
                EVENT_PRE_COMPACT,
                Input {
                    session_id: session_id.into(),
                    source: source.into(),
                    ..Default::default()
                },
            )
            .await;
        match r {
            None => (false, String::new(), String::new()),
            Some(r) if !r.allowed => (true, r.message, String::new()),
            Some(r) => (false, String::new(), r.additional_context),
        }
    }

    /// Go `executeSubagentStopHooks`: always on the parent's executor.
    pub(crate) async fn execute_subagent_stop_hooks(
        &self,
        ctx: &Context,
        parent_session_id: &str,
        child_session_id: &str,
        parent_agent: &Agent,
        sub_agent_name: &str,
        response: &str,
    ) {
        self.dispatch_hook(
            ctx,
            parent_agent,
            EVENT_SUBAGENT_STOP,
            Input {
                session_id: child_session_id.into(),
                parent_session_id: parent_session_id.into(),
                agent_name: sub_agent_name.into(),
                stop_response: response.into(),
                ..Default::default()
            },
        )
        .await;
    }

    /// Go `messagesWithDynamicContext`: prompt files pass the guard first.
    /// With cache-stable prompts the sources update the session's frozen
    /// instruction snapshot; otherwise stored instruction context is cleared
    /// and dynamic context rides as extra system messages.
    pub(crate) async fn messages_with_dynamic_context(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        guard_sources: &[InstructionContext],
        sources: &[InstructionSource],
        legacy_extras: &[ChatMessage],
    ) -> std::result::Result<Vec<ChatMessage>, String> {
        let stable = self.inner.cache_stable_prompts;
        self.check_prompt_files(ctx, sess, a, guard_sources, stable)
            .await?;
        if !stable {
            let cleared = sess.write().unwrap().clear_instruction_context();
            if cleared {
                self.store_session_metadata(sess).await;
            }
            return Ok(sess
                .read()
                .unwrap()
                .get_messages_without_instruction_context(a, legacy_extras));
        }
        let changed = sess.write().unwrap().prepare_instruction_context(sources);
        if changed {
            self.store_session_metadata(sess).await;
        }
        Ok(sess.read().unwrap().get_messages(a))
    }
}
