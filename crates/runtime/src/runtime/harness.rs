//! Port of docker-agent `pkg/runtime/harness.go` and
//! `pkg/runtime/harness_provider.go`: agents configured with `harness:`
//! delegate their turn to an external coding harness (Claude Code, Codex,
//! ...). The driver contract is Go `pkg/harness`, which no crate ports yet,
//! so it lives here as a small seam ([`HarnessProvider`] + [`HarnessFactory`]).
//!
//! Deviations:
//! - No OTel span (`runtime.harness`); `traceAttributesForHarness` is logged.
//! - Go streams the answer into an `answerDraft` checkpoint; the runtime's
//!   draft persistence is not ported, so the message is stored once at the end.
//! - `isolatedWorktree` background runtimes are not ported.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

use async_trait::async_trait;
use ruagent_config::latest::HarnessConfig;
use ruagent_core::chat::{
    FinishReason, Message as ChatMessage, MessagePartType, MessageRole, Usage as ChatUsage,
};
use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
use ruagent_core::{Context, Result};

use super::event::{Event, EventSink, MessageUsage};
use super::local::LocalRuntime;
use crate::agent::Agent;
use crate::runtime::artifacts::{FALLBACK_DISPLAY_NAME, sanitize_mime_type};
use crate::session::{self, SharedSession};

/// Go `harness.EventType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessEventType {
    Text,
    Result,
    ToolCallStart,
    ToolCallDelta,
    ToolCall,
    ToolResult,
    Reasoning,
    SessionId,
}

/// Go `harness.Event`: one streamed event from an external harness.
#[derive(Debug, Clone, PartialEq)]
pub struct HarnessEvent {
    pub kind: HarnessEventType,
    pub text: String,
    pub result: String,
    pub session_id: String,
    pub usage: Option<HarnessUsage>,
    pub tool_id: String,
    pub tool_name: String,
    pub tool_args: String,
    pub tool_output: String,
    pub tool_error: bool,
    pub reasoning: String,
}

impl HarnessEvent {
    pub fn new(kind: HarnessEventType) -> Self {
        Self {
            kind,
            text: String::new(),
            result: String::new(),
            session_id: String::new(),
            usage: None,
            tool_id: String::new(),
            tool_name: String::new(),
            tool_args: String::new(),
            tool_output: String::new(),
            tool_error: false,
            reasoning: String::new(),
        }
    }
}

/// Go `harness.Usage`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HarnessUsage {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_input_tokens: i64,
    pub cache_creation_input_tokens: i64,
    pub total_cost_usd: f64,
}

/// Event callback handed to a harness run.
pub type HarnessHandler<'a> = &'a mut (dyn FnMut(HarnessEvent) + Send);

/// Go `harness.Provider`, with the optional `Completer` / `Eliciter`
/// capabilities as default methods.
#[async_trait]
pub trait HarnessProvider: Send + Sync {
    fn name(&self) -> String;
    async fn run(&self, ctx: &Context, prompt: &str, handle: HarnessHandler<'_>) -> Result<()>;
    async fn resume(
        &self,
        ctx: &Context,
        session_id: &str,
        prompt: &str,
        handle: HarnessHandler<'_>,
    ) -> Result<()>;
    /// Go `Completer.Complete`: `None` when the driver cannot answer
    /// one-shot prompts.
    async fn complete(
        &self,
        _ctx: &Context,
        _system_prompt: &str,
        _prompt: &str,
    ) -> Option<Result<String>> {
        None
    }
    /// Go `EffortResolver.SupportedEffortLevels`: `None` when the driver
    /// does not resolve effort levels.
    async fn supported_effort_levels(&self, _ctx: &Context) -> Option<Result<EffortCapabilities>> {
        None
    }
    /// Go `Eliciter.WithElicitation`: `None` when the harness cannot ask
    /// mid-turn questions through the elicitation flow.
    fn with_elicitation(
        &self,
        _elicit: ruagent_tools::elicitation::ElicitationHandler,
    ) -> Option<Arc<dyn HarnessProvider>> {
        None
    }
}

/// Go `harness.EffortCapabilities`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EffortCapabilities {
    pub levels: Vec<ruagent_support::effort::Level>,
    /// `None` = adaptive (Go's empty level).
    pub current: Option<ruagent_support::effort::Level>,
}

/// Go `harness.ErrDiscoveryPending`.
pub const ERR_DISCOVERY_PENDING: &str = "harness capability discovery in progress";

/// Go `nonBlockingDiscoveryKey`.
#[derive(Clone, Copy)]
struct NonBlockingDiscovery(bool);

/// Go `harness.WithNonBlockingDiscovery`.
pub fn with_non_blocking_discovery(ctx: &Context) -> Context {
    ctx.with_value(NonBlockingDiscovery(true))
}

/// Go `harness.WithBlockingDiscovery`.
pub fn with_blocking_discovery(ctx: &Context) -> Context {
    ctx.with_value(NonBlockingDiscovery(false))
}

/// Go `harness.NonBlockingDiscovery`.
pub fn non_blocking_discovery(ctx: &Context) -> bool {
    ctx.value::<NonBlockingDiscovery>().is_some_and(|v| v.0)
}

/// Go `harness.Factory`.
pub type HarnessFactory =
    Arc<dyn Fn(&HarnessConfig) -> Result<Arc<dyn HarnessProvider>> + Send + Sync>;

/// Go `ErrHarnessNotRegistered`.
pub const ERR_HARNESS_NOT_REGISTERED: &str =
    "harness agents need a driver: call runtime.RegisterHarness(codingharness.Factory)";

fn global_factory() -> &'static RwLock<Option<HarnessFactory>> {
    static F: OnceLock<RwLock<Option<HarnessFactory>>> = OnceLock::new();
    F.get_or_init(|| RwLock::new(None))
}

/// Go `RegisterHarness`: the process-wide driver for `harness:` agents.
/// Prefer `LocalRuntimeBuilder::with_harness_factory` per runtime.
pub fn register_harness(factory: HarnessFactory) {
    *global_factory().write().unwrap() = Some(factory);
}

/// Go `harnessLabel`: the model-slot label, e.g. "claude-code/opus".
pub fn harness_label(cfg: Option<&HarnessConfig>) -> String {
    let Some(cfg) = cfg else {
        return String::new();
    };
    let model = cfg.model.trim();
    if model.is_empty() {
        cfg.r#type.clone()
    } else {
        format!("{}/{model}", cfg.r#type)
    }
}

/// Go `harnessToolCall`.
#[derive(Debug, Clone)]
struct HarnessToolCall {
    key: String,
    call: ToolCall,
    definition: Tool,
}

/// Go `newHarnessToolCall`.
fn new_harness_tool_call(seq: usize, ev: &HarnessEvent, arguments: String) -> HarnessToolCall {
    let name = if ev.tool_name.is_empty() {
        "tool".to_string()
    } else {
        ev.tool_name.clone()
    };
    let (key, call_id) = if ev.tool_id.is_empty() {
        let id = format!("harness-{seq}");
        (id.clone(), id)
    } else {
        (ev.tool_id.clone(), format!("harness-{}", ev.tool_id))
    };
    HarnessToolCall {
        key,
        call: ToolCall {
            id: call_id,
            kind: "function".into(),
            function: FunctionCall {
                name: name.clone(),
                arguments,
            },
            ..Default::default()
        },
        definition: Tool {
            name,
            category: "harness".into(),
            description: "Tool call reported by an external coding harness".into(),
            ..Default::default()
        },
    }
}

/// Go `pendingToolCallForEvent`: by tool ID, or the sole pending call.
fn pending_tool_call_for_event(
    pending: &HashMap<String, HarnessToolCall>,
    ev: &HarnessEvent,
) -> Option<HarnessToolCall> {
    if !ev.tool_id.is_empty() {
        return pending.get(&ev.tool_id).cloned();
    }
    if pending.len() != 1 {
        return None;
    }
    pending.values().next().cloned()
}

/// Go `harnessToolResult`.
fn harness_tool_result(ev: &HarnessEvent) -> ToolCallResult {
    let output = if ev.tool_output.is_empty() {
        "Completed by external harness."
    } else {
        ev.tool_output.as_str()
    };
    if ev.tool_error {
        ToolCallResult::error(output)
    } else {
        ToolCallResult::success(output)
    }
}

/// Go `harnessToolCallArguments`: JSON objects pass through; anything else
/// is wrapped as `{"input": ...}`.
fn harness_tool_call_arguments(ev: &HarnessEvent) -> String {
    let args = ev.tool_args.trim();
    if args.is_empty() {
        return String::new();
    }
    if serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(args).is_ok() {
        return args.to_string();
    }
    serde_json::json!({"input": ev.tool_args}).to_string()
}

/// Go `shouldSkipHarnessToolCall`.
fn should_skip_harness_tool_call(ev: &HarnessEvent) -> bool {
    !ev.tool_name.trim().is_empty() && ev.tool_args.trim().is_empty() && ev.tool_id.is_empty()
}

/// Go `isHarnessReplayText`: a harness re-sending its whole answer.
fn is_harness_replay_text(existing: &str, next: &str) -> bool {
    if existing.is_empty() || next.is_empty() {
        return false;
    }
    normalize_harness_text(existing) == normalize_harness_text(next)
}

/// Go `normalizeHarnessText`.
fn normalize_harness_text(s: &str) -> String {
    s.replace("\r\n", "\n").trim().to_string()
}

/// Go `harnessUsage`.
fn harness_usage(u: Option<&HarnessUsage>) -> Option<ChatUsage> {
    let u = u?;
    Some(ChatUsage {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        cached_input_tokens: u.cache_read_input_tokens,
        cache_write_tokens: u.cache_creation_input_tokens,
        ..Default::default()
    })
}

/// Go `harnessSessionAttributeKey`.
fn harness_session_attribute_key(session_id: &str, a: &Agent) -> String {
    format!(
        "docker-agent.harness.session.{session_id}.{}.{}",
        a.name(),
        harness_label(a.harness().as_ref())
    )
}

/// Go `harnessSessionIDFor`.
fn harness_session_id_for(sess: &session::Session, a: &Agent) -> String {
    sess.attributes
        .get(&harness_session_attribute_key(&sess.id, a))
        .cloned()
        .unwrap_or_default()
}

/// Go `harnessInputMessages`: on resume only the latest user turn; on a
/// fresh harness session the full delegated context.
fn harness_input_messages(sess: &session::Session, harness_session_id: &str) -> Vec<ChatMessage> {
    if harness_session_id.is_empty() {
        fresh_harness_messages(sess)
    } else {
        latest_user_turn(sess)
    }
}

/// Go `latestUserTurn`.
fn latest_user_turn(sess: &session::Session) -> Vec<ChatMessage> {
    sess.messages
        .iter()
        .rev()
        .filter_map(|i| i.message.as_ref())
        .find(|m| !m.implicit && m.message.role == MessageRole::User)
        .map(|m| vec![m.message.clone()])
        .unwrap_or_default()
}

/// Go `freshHarnessMessages`: system and user messages in order; empty when
/// nothing meaningful (only implicit filler) is present.
fn fresh_harness_messages(sess: &session::Session) -> Vec<ChatMessage> {
    let mut msgs = Vec::new();
    let mut meaningful = false;
    for m in sess.messages.iter().filter_map(|i| i.message.as_ref()) {
        match m.message.role {
            MessageRole::System => {
                msgs.push(m.message.clone());
                meaningful = true;
            }
            MessageRole::User => {
                msgs.push(m.message.clone());
                meaningful |= !m.implicit;
            }
            _ => {}
        }
    }
    if meaningful { msgs } else { Vec::new() }
}

/// Go `harnessPrompt`.
fn harness_prompt(messages: &[ChatMessage]) -> String {
    messages
        .iter()
        .map(harness_message_content)
        .filter(|c| !c.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Go `harnessMessageContent`: attachments become textual references;
/// document metadata is sanitised before interpolation.
fn harness_message_content(msg: &ChatMessage) -> String {
    let mut parts = Vec::new();
    if !msg.content.is_empty() {
        parts.push(msg.content.clone());
    }
    for part in &msg.multi_content {
        match part.kind {
            Some(MessagePartType::Text) if !part.text.is_empty() => parts.push(part.text.clone()),
            Some(MessagePartType::File) => {
                if let Some(f) = part.file.as_ref().filter(|f| !f.path.is_empty()) {
                    parts.push(format!("Attached file: {}", f.path));
                }
            }
            Some(MessagePartType::ImageUrl) => {
                if let Some(u) = part.image_url.as_ref().filter(|u| !u.url.is_empty()) {
                    parts.push(format!("Attached image: {}", u.url));
                }
            }
            Some(MessagePartType::Document) => {
                let Some(doc) = &part.document else { continue };
                let mut name = ruagent_core::chat::sanitize_display_name(&doc.name);
                if name.is_empty() {
                    name = FALLBACK_DISPLAY_NAME.into();
                }
                if doc.source.inline_text.is_empty() {
                    parts.push(format!(
                        "Attached document: {name} ({})",
                        sanitize_mime_type(&doc.mime_type)
                    ));
                } else {
                    parts.push(format!(
                        "Attached document {name}:\n{}",
                        doc.source.inline_text
                    ));
                }
            }
            _ => {}
        }
    }
    parts.join("\n\n")
}

/// Go `shouldWarnOnCacheMiss`: a turn past the first that read nothing from
/// the prompt cache.
pub(crate) fn should_warn_on_cache_miss(
    enabled: bool,
    sess: &session::Session,
    usage: Option<&MessageUsage>,
) -> bool {
    let Some(usage) = usage else {
        return false;
    };
    if !enabled || usage.usage.cached_input_tokens > 0 {
        return false;
    }
    if usage.usage.input_tokens == 0 && usage.usage.cache_write_tokens == 0 {
        return false;
    }
    sess.own_messages()
        .iter()
        .filter(|m| m.message.role == MessageRole::Assistant)
        .nth(1)
        .is_some()
}

/// Go `usageHasTokens`.
pub fn usage_has_tokens(usage: Option<&ChatUsage>) -> bool {
    usage.is_some_and(|u| {
        u.input_tokens > 0
            || u.output_tokens > 0
            || u.cached_input_tokens > 0
            || u.cache_write_tokens > 0
    })
}

/// Mutable state of one harness turn (Go `runHarnessAgent`'s closures).
struct HarnessTurn<'a> {
    agent: &'a str,
    session_id: &'a str,
    message_id: &'a str,
    events: &'a EventSink,
    seq: usize,
    pending: HashMap<String, HarnessToolCall>,
    streamed: String,
    reasoning: String,
    final_result: String,
    usage: Option<ChatUsage>,
    cost: f64,
    reported_session_id: String,
}

impl HarnessTurn<'_> {
    fn start_tool_call(&mut self, ev: &HarnessEvent) -> HarnessToolCall {
        self.seq += 1;
        let pending = new_harness_tool_call(self.seq, ev, String::new());
        self.pending.insert(pending.key.clone(), pending.clone());
        self.events.emit(Event::partial_tool_call(
            pending.call.clone(),
            pending.definition.clone(),
            self.agent,
        ));
        pending
    }

    fn emit_tool_call_delta(&mut self, ev: &HarnessEvent) {
        if ev.tool_args.is_empty() {
            return;
        }
        let pending = match pending_tool_call_for_event(&self.pending, ev) {
            Some(p) => p,
            None if ev.tool_name.is_empty() => return,
            None => self.start_tool_call(ev),
        };
        self.events.emit(Event::partial_tool_call(
            ToolCall {
                id: pending.call.id.clone(),
                kind: pending.call.kind.clone(),
                function: FunctionCall {
                    name: pending.call.function.name.clone(),
                    arguments: ev.tool_args.clone(),
                },
                ..Default::default()
            },
            Tool::default(),
            self.agent,
        ));
    }

    fn complete_tool_call(&mut self, ev: &HarnessEvent) {
        let Some(pending) = pending_tool_call_for_event(&self.pending, ev) else {
            return;
        };
        let result = harness_tool_result(ev);
        let output = result.output.clone();
        self.events.emit(Event::tool_call_response(
            &pending.call.id,
            pending.definition.clone(),
            Some(result),
            &output,
            self.agent,
        ));
        self.pending.remove(&pending.key);
    }

    fn complete_remaining_tool_calls(&mut self, result: ToolCallResult) {
        for (_, pending) in self.pending.drain() {
            self.events.emit(Event::tool_call_response(
                &pending.call.id,
                pending.definition,
                Some(result.clone()),
                &result.output,
                self.agent,
            ));
        }
    }

    fn handle(&mut self, ev: HarnessEvent) {
        match ev.kind {
            HarnessEventType::SessionId => {
                self.reported_session_id = ev.session_id.trim().to_string()
            }
            HarnessEventType::Text => {
                if ev.text.is_empty() || is_harness_replay_text(&self.streamed, &ev.text) {
                    return;
                }
                self.streamed.push_str(&ev.text);
                self.events.emit(Event::agent_choice(
                    self.agent,
                    self.session_id,
                    &ev.text,
                    self.message_id,
                ));
            }
            HarnessEventType::Reasoning => {
                if !ev.reasoning.is_empty() {
                    self.reasoning.push_str(&ev.reasoning);
                    self.events.emit(Event::agent_choice_reasoning(
                        self.agent,
                        self.session_id,
                        &ev.reasoning,
                        self.message_id,
                    ));
                }
            }
            HarnessEventType::ToolCallStart => {
                self.start_tool_call(&ev);
            }
            HarnessEventType::ToolCallDelta => self.emit_tool_call_delta(&ev),
            HarnessEventType::ToolCall => {
                if should_skip_harness_tool_call(&ev) {
                    return;
                }
                if let Some(mut pending) = pending_tool_call_for_event(&self.pending, &ev) {
                    let arguments = harness_tool_call_arguments(&ev);
                    if !arguments.is_empty() {
                        pending.call.function.arguments = arguments;
                        self.pending.insert(pending.key.clone(), pending.clone());
                    }
                    self.events.emit(Event::tool_call(
                        pending.call,
                        pending.definition,
                        self.agent,
                    ));
                    return;
                }
                self.seq += 1;
                let pending =
                    new_harness_tool_call(self.seq, &ev, harness_tool_call_arguments(&ev));
                self.pending.insert(pending.key.clone(), pending.clone());
                self.events.emit(Event::tool_call(
                    pending.call,
                    pending.definition,
                    self.agent,
                ));
            }
            HarnessEventType::ToolResult => self.complete_tool_call(&ev),
            HarnessEventType::Result => {
                if !ev.result.is_empty() {
                    self.final_result = ev.result;
                }
                if let Some(u) = &ev.usage {
                    self.usage = harness_usage(Some(u));
                    self.cost = u.total_cost_usd;
                }
            }
        }
    }
}

impl LocalRuntime {
    /// Go `newHarnessProvider`: the runtime's factory, else the global one.
    pub(crate) fn new_harness_provider(
        &self,
        cfg: Option<&HarnessConfig>,
    ) -> Result<Arc<dyn HarnessProvider>> {
        let factory = match &self.inner.harness_factory {
            Some(f) => f.clone(),
            None => global_factory().read().unwrap().clone(),
        };
        let (Some(factory), Some(cfg)) = (factory, cfg) else {
            return Err(ruagent_core::Error::Other(anyhow::anyhow!(
                ERR_HARNESS_NOT_REGISTERED
            )));
        };
        factory(cfg)
    }

    /// Go `harnessTitleGenerator`: a harness agent has no models; its driver
    /// titles the session. Deviation: Go checks for `harness.Completer` up
    /// front, Rust drivers report it per call (`complete` → `None`), so a
    /// driver that cannot complete fails each title attempt instead.
    pub(crate) fn harness_title_generator(
        &self,
        a: &Agent,
    ) -> Option<crate::sessiontitle::Generator> {
        let provider = self.new_harness_provider(a.harness().as_ref()).ok()?;
        crate::sessiontitle::Generator::from_completers(vec![Arc::new(HarnessCompleter(provider))])
    }

    /// Go `agentModelLabel`: the harness label or the agent's model ID.
    pub(crate) fn agent_model_label(&self, a: &Agent) -> String {
        if a.has_harness() {
            return harness_label(a.harness().as_ref());
        }
        self.effective_model_id(a)
            .map(|m| m.to_string())
            .unwrap_or_default()
    }

    /// Go `harnessThinkingLevels`: through the driver's effort resolver.
    pub async fn harness_thinking_levels(
        &self,
        ctx: &Context,
        cfg: Option<&HarnessConfig>,
    ) -> Result<EffortCapabilities> {
        let kind = cfg.map(|c| c.r#type.clone()).unwrap_or_default();
        let unsupported = || {
            ruagent_core::Error::Other(anyhow::anyhow!(
                "harness {kind:?} does not support thinking levels: {}",
                super::ERR_UNSUPPORTED
            ))
        };
        let Ok(p) = self.new_harness_provider(cfg) else {
            return Err(unsupported());
        };
        match p.supported_effort_levels(ctx).await {
            Some(Err(e)) if e.to_string() == ERR_DISCOVERY_PENDING => Err(e),
            Some(Ok(caps)) if !caps.levels.is_empty() => Ok(caps),
            _ => Err(unsupported()),
        }
    }

    /// Go `harnessThinkingLabel`.
    pub async fn harness_thinking_label(
        &self,
        ctx: &Context,
        cfg: Option<&HarnessConfig>,
    ) -> String {
        self.harness_thinking_label_with_pending(ctx, cfg).await.0
    }

    /// Go `harnessThinkingLabelWithPending`: non-blocking discovery so
    /// display-only snapshots never wait on an external CLI.
    pub async fn harness_thinking_label_with_pending(
        &self,
        ctx: &Context,
        cfg: Option<&HarnessConfig>,
    ) -> (String, bool) {
        match self
            .harness_thinking_levels(&with_non_blocking_discovery(ctx), cfg)
            .await
        {
            Err(e) if e.to_string() == ERR_DISCOVERY_PENDING => (String::new(), true),
            Err(_) => (String::new(), false),
            Ok(caps) => match caps.current {
                None => ("adaptive".into(), false),
                Some(ruagent_support::effort::Level::None) => ("off".into(), false),
                Some(l) => (l.as_str().into(), false),
            },
        }
    }

    /// Go `applyHarnessThinkingLevel`: the agent's next turns pass the
    /// picked level to the CLI.
    pub async fn apply_harness_thinking_level(
        &self,
        ctx: &Context,
        a: &Agent,
        pick: impl FnOnce(
            &[ruagent_support::effort::Level],
            Option<ruagent_support::effort::Level>,
        ) -> Result<ruagent_support::effort::Level>,
    ) -> Result<ruagent_support::effort::Level> {
        let caps = self
            .harness_thinking_levels(ctx, a.harness().as_ref())
            .await?;
        let next = pick(&caps.levels, caps.current)?;
        a.set_harness_effort(next.as_str().into());
        tracing::info!(
            agent = a.name(),
            level = next.as_str(),
            "Set agent thinking level"
        );
        Ok(next)
    }

    /// Go `harnessElicitation`: `None` when nobody can answer, so the harness
    /// keeps asking in plain text.
    fn harness_elicitation(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
    ) -> Option<ruagent_tools::elicitation::ElicitationHandler> {
        let (sid, non_interactive) = {
            let s = sess.read().unwrap();
            (s.id.clone(), s.non_interactive)
        };
        if self.inner.non_interactive
            || non_interactive
            || self.background_elicitation_unanswerable(ctx)
        {
            return None;
        }
        let rt = self.clone();
        let agent = a.name().to_string();
        Some(Arc::new(
            move |ctx: Context, req: ruagent_core::elicitation::ElicitParams| {
                let rt = rt.clone();
                let spec = super::elicitation::ElicitationSpec {
                    message: req.message,
                    mode: req.mode.unwrap_or_default(),
                    schema: req.requested_schema,
                    meta: req.meta,
                    agent_name: agent.clone(),
                    session_id: sid.clone(),
                    ..Default::default()
                };
                Box::pin(async move { rt.request_elicitation(&ctx, spec).await })
            },
        ))
    }

    /// Go `rememberHarnessSessionID`: sub-sessions persist with their parent.
    async fn remember_harness_session_id(
        &self,
        sess: &SharedSession,
        a: &Agent,
        harness_session_id: &str,
    ) {
        {
            let mut s = sess.write().unwrap();
            let key = harness_session_attribute_key(&s.id, a);
            s.set_attribute(key, harness_session_id);
        }
        self.store_session_metadata(sess).await;
    }

    /// Go `recordPromptAcceptance`: marks the prompt admitted even when the
    /// provider then fails.
    pub(crate) async fn record_prompt_acceptance(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        prompt: Option<&session::Message>,
    ) {
        let Some(prompt) = prompt else { return };
        if ctx.is_cancelled() || !sess.write().unwrap().mark_prompt_accepted(prompt) {
            return;
        }
        self.persist_metadata(sess).await;
    }

    /// Go `recordHarnessAssistantMessage`.
    #[allow(clippy::too_many_arguments)]
    async fn record_harness_assistant_message(
        &self,
        sess: &SharedSession,
        a: &Agent,
        turn: &HarnessTurn<'_>,
        content: &str,
        model_id: &str,
        events: &EventSink,
    ) {
        if content.trim().is_empty() && turn.reasoning.is_empty() && turn.usage.is_none() {
            return;
        }
        let msg = ChatMessage {
            message_id: turn.message_id.into(),
            reasoning_content: turn.reasoning.clone(),
            role: MessageRole::Assistant,
            content: content.into(),
            created_at: self.now_rfc3339(),
            usage: turn.usage.clone(),
            model: model_id.into(),
            cost: turn.cost,
            finish_reason: Some(FinishReason::Stop),
            ..Default::default()
        };
        self.add_message(
            sess,
            session::Message::agent(a.name(), msg),
            a.name(),
            events,
        )
        .await;
        let Some(usage) = turn.usage.clone() else {
            return;
        };
        let input = usage.input_tokens + usage.cached_input_tokens + usage.cache_write_tokens;
        sess.write().unwrap().set_usage(input, usage.output_tokens);
        let msg_usage = MessageUsage {
            usage,
            cost: turn.cost,
            model: model_id.into(),
            finish_reason: Some(FinishReason::Stop),
        };
        let (sid, mut usage_event, warn) = {
            let s = sess.read().unwrap();
            let warn = should_warn_on_cache_miss(
                ruagent_platform::userconfig::get().cache_miss_warnings_enabled(),
                &s,
                Some(&msg_usage),
            );
            (
                s.id.clone(),
                Self::session_usage(&s, 0, a.compaction_trigger().effective_fraction(0)),
                warn,
            )
        };
        usage_event.last_message = Some(msg_usage);
        self.store_usage(sess).await;
        events.emit(Event::token_usage(&sid, a.name(), usage_event));
        if warn {
            events.emit(Event::warning(
                "This agent turn did not use the prompt cache.",
                a.name(),
            ));
        }
    }

    /// Go `runHarnessAgent`: one turn delegated to the agent's harness;
    /// returns the turn-end reason.
    pub(crate) async fn run_harness_agent(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        pending_prompt: Option<&session::Message>,
        events: &EventSink,
    ) -> &'static str {
        let sid = sess.read().unwrap().id.clone();
        tracing::debug!(agent = a.name(), session.id = %sid, harness.type = a.harness_type(), "runtime.harness");
        let mut provider = match self.new_harness_provider(a.harness().as_ref()) {
            Ok(p) => p,
            Err(e) => {
                let msg = format!("failed to configure harness: {e}");
                self.emit_error(sess, super::event::ERROR_CODE_MODEL_ERROR, &msg, events)
                    .await;
                self.notify_error(ctx, a, sess, &msg).await;
                return super::loop_steps::TURN_END_REASON_ERROR;
            }
        };
        if let Some(elicit) = self.harness_elicitation(ctx, sess, a) {
            if let Some(p) = provider.with_elicitation(elicit) {
                provider = p;
            }
        }

        let model_id = self.agent_model_label(a);
        events.emit(Event::agent_info(
            a.name(),
            &model_id,
            a.description(),
            a.welcome_message(),
            0,
        ));

        let reason = self
            .run_harness_turn(ctx, sess, a, provider, &model_id, pending_prompt, events)
            .await;
        let reason = if ctx.is_cancelled() && reason == super::loop_steps::TURN_END_REASON_NORMAL {
            super::loop_steps::TURN_END_REASON_CANCELED
        } else {
            reason
        };
        self.execute_turn_end_hooks(&ctx.without_cancel(), sess, a, reason)
            .await;
        reason
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_harness_turn(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        provider: Arc<dyn HarnessProvider>,
        model_id: &str,
        pending_prompt: Option<&session::Message>,
        events: &EventSink,
    ) -> &'static str {
        use super::loop_steps::{
            TURN_END_REASON_CANCELED, TURN_END_REASON_ERROR, TURN_END_REASON_HOOK_BLOCKED,
            TURN_END_REASON_NORMAL,
        };
        // Harnesses take one user prompt: lifecycle hooks run, injected
        // instructions are not forwarded.
        self.execute_turn_start_hooks(ctx, sess, a).await;
        let (sid, harness_session_id, mut messages) = {
            let s = sess.read().unwrap();
            let hsid = harness_session_id_for(&s, a);
            let msgs = harness_input_messages(&s, &hsid);
            (s.id.clone(), hsid, msgs)
        };
        let (stop, msg, rewritten) = self
            .execute_before_llm_call_hooks(ctx, sess, a, model_id, 1, &messages)
            .await;
        if stop {
            tracing::warn!(agent = a.name(), session_id = %sid, reason = %msg, "before_llm_call hook signalled run termination");
            self.emit_hook_driven_shutdown(ctx, a, sess, &msg, events)
                .await;
            return TURN_END_REASON_HOOK_BLOCKED;
        }
        if let Some(r) = rewritten {
            messages = r;
        }
        // Harness labels are not models.dev identities: capability-gated
        // transforms skip on missing capabilities.
        if let Some(prep) = &self.inner.fallback.prepare {
            messages = prep.apply(ctx, &sid, a.name(), model_id, None, false, messages);
        }
        // A harness keeps its own conversation, where a prompt stays.
        if ruagent_core::chat::has_unstored(&messages) {
            messages.retain(|m| !m.unstored);
            events.emit(Event::warning(
                &format!("Agent {} runs on an external harness, which keeps its own conversation: the context given for this request only was not sent to it.", a.name()),
                a.name(),
            ));
        }
        let prompt = harness_prompt(&messages).trim().to_string();
        if prompt.is_empty() {
            let msg = "cannot run external harness without a user prompt";
            self.emit_error(sess, super::event::ERROR_CODE_MODEL_ERROR, msg, events)
                .await;
            self.notify_error(ctx, a, sess, msg).await;
            return TURN_END_REASON_ERROR;
        }

        let message_id = uuid::Uuid::new_v4().to_string();
        let mut turn = HarnessTurn {
            agent: a.name(),
            session_id: &sid,
            message_id: &message_id,
            events,
            seq: 0,
            pending: HashMap::new(),
            streamed: String::new(),
            reasoning: String::new(),
            final_result: String::new(),
            usage: None,
            cost: 0.0,
            reported_session_id: String::new(),
        };
        self.record_prompt_acceptance(ctx, sess, pending_prompt)
            .await;
        let res = {
            let mut handle = |ev: HarnessEvent| turn.handle(ev);
            if harness_session_id.is_empty() {
                provider.run(ctx, &prompt, &mut handle).await
            } else {
                provider
                    .resume(ctx, &harness_session_id, &prompt, &mut handle)
                    .await
            }
        };
        // Keep a new thread resumable even when its first turn fails.
        let reported = turn.reported_session_id.clone();
        if !reported.is_empty()
            && reported != harness_session_id
            && (res.is_ok() || harness_session_id.is_empty())
        {
            self.remember_harness_session_id(sess, a, &reported).await;
        }
        if let Err(e) = res {
            if ctx.is_cancelled() {
                turn.complete_remaining_tool_calls(ToolCallResult::error(
                    "External harness was canceled.",
                ));
                return TURN_END_REASON_CANCELED;
            }
            let msg = format!("harness {} failed: {e}", provider.name());
            turn.complete_remaining_tool_calls(ToolCallResult::error(&msg));
            self.emit_error(sess, super::event::ERROR_CODE_MODEL_ERROR, &msg, events)
                .await;
            self.notify_error(ctx, a, sess, &msg).await;
            return TURN_END_REASON_ERROR;
        }
        turn.complete_remaining_tool_calls(ToolCallResult::success(
            "Completed by external harness.",
        ));

        let mut content = turn.streamed.trim().to_string();
        if content.is_empty() && !turn.final_result.trim().is_empty() {
            content = turn.final_result.trim().to_string();
            events.emit(Event::agent_choice(a.name(), &sid, &content, &message_id));
        }
        // A harness reports 0 when it omits a cost: surface only non-zero
        // figures so a billed turn is never reported as free.
        let hook_cost = (turn.cost != 0.0).then_some(turn.cost);
        self.execute_after_llm_call_hooks(
            ctx,
            sess,
            a,
            model_id,
            &content,
            turn.usage.as_ref(),
            hook_cost,
        )
        .await;
        self.record_harness_assistant_message(sess, a, &turn, &content, model_id, events)
            .await;
        self.execute_stop_hooks(ctx, sess, a, &content).await;
        TURN_END_REASON_NORMAL
    }
}

/// A harness driver as a title [`crate::sessiontitle::Completer`].
struct HarnessCompleter(Arc<dyn HarnessProvider>);

#[async_trait]
impl crate::sessiontitle::Completer for HarnessCompleter {
    fn name(&self) -> String {
        self.0.name()
    }

    async fn complete(&self, ctx: &Context, system: &str, prompt: &str) -> Result<String> {
        self.0
            .complete(ctx, system, prompt)
            .await
            .unwrap_or_else(|| {
                Err(ruagent_core::Error::Other(anyhow::anyhow!(
                    "harness {} cannot complete prompts",
                    self.0.name()
                )))
            })
    }
}
