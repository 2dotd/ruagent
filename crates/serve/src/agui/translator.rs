//! Port of docker-agent `pkg/agui/translator.go`: keeps the AG-UI stream the
//! runtime produced well formed — everything started is ended before the
//! terminal event, and nothing follows it.
//!
//! Go source: `docker-agent/pkg/agui/translator.go`.
//!
//! Deviations from Go (recorded in `docs/port/serve-agui.md`):
//! - Go holds `[]*invocation` pointers; this port holds `Vec<Invocation>`
//!   with `tool_calls: HashMap<ToolCallKey, usize>` indexing into it, and
//!   every mutation goes through that index.
//! - CUSTOM event values serialize the whole runtime event
//!   (`serde_json::to_value`); Go marshals its `runtime.Event` interface
//!   value directly. The wire shape follows the Rust runtime's event JSON.
//! - Go's `callRecord` type lives here in Go as `translator.go`'s; this port
//!   declares it in [`super::frontend_tools`] (where its consumers live).
//! - `math.MaxInt` flush bounds become `i64::MAX`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use ruagent_core::chat::FinishReason;
use ruagent_core::tools::ToolCall;
use ruagent_runtime::runtime::event::{AgentContext, Event as RtEvent};
use ruagent_runtime::runtime::loop_steps::{
    TURN_END_REASON_CANCELED, TURN_END_REASON_CLIENT_TOOL_CALLS, TURN_END_REASON_ERROR,
    TURN_END_REASON_NORMAL,
};
use uuid::Uuid;

use super::events::{
    CustomEvent, Event, Interrupt, ReasoningEndEvent, ReasoningMessageContentEvent,
    ReasoningMessageEndEvent, ReasoningMessageStartEvent, ReasoningStartEvent, RunErrorEvent,
    RunFinishedEvent, RunFinishedOutcome, StepFinishedEvent, StepStartedEvent,
    TextMessageContentEvent, TextMessageEndEvent, TextMessageStartEvent, ToolCallArgsEvent,
    ToolCallEndEvent, ToolCallResultEvent, ToolCallStartEvent, EVENT_TYPE_STATE_DELTA,
    EVENT_TYPE_STATE_SNAPSHOT,
};
use super::frontend_tools::{Answers, CallRecord};
use super::state::{state_events, SharedState};
use super::usage::RunUsage;
use super::version::run_started_event;

/// Namespaces the runtime events forwarded as AG-UI CUSTOM.
const CUSTOM_EVENT_PREFIX: &str = "docker-agent.";

/// Bounds the warnings about its input a run starts with.
const MAX_WARNINGS: usize = 32;

const ERROR_CODE_CANCELED: &str = "canceled";
const ERROR_CODE_FAILED: &str = "run_failed";
const ERROR_CODE_LENGTH: &str = "length";
const ERROR_CODE_REFUSAL: &str = "refusal";

const EMPTY_TOOL_RESULT: &str = "(no output)";
const RETRACTED_TOOL_RESULT: &str = "(retracted: the call was not executed)";
const MISSING_TOOL_RESULT: &str = "(no result)";
const ABANDONED_TOOL_RESULT: &str = "(canceled: the run ended before reporting a result)";
/// Go `unansweredToolResult` (`frontend_tools.go`).
const UNANSWERED_TOOL_RESULT: &str = "the application did not answer this tool call";

/// Where a tool call is in its life on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolCallState {
    /// Announced, waiting for its end. Go's zero state is none of these;
    /// [`Invocation::default`] makes Open the zero, set before any use.
    #[default]
    Open,
    Ended,
    Answered,
}

/// One tool call: the runtime may reuse a call ID in a later turn (the XML
/// fallback numbers calls from call_0), so each gets its own wire ID.
#[derive(Debug, Clone, Default)]
pub struct Invocation {
    pub key: ToolCallKey,
    pub id: String,
    pub state: ToolCallState,
    /// Running: the tool runs, or its approval was answered; a result follows.
    pub running: bool,
    /// Result is what the call returned after its run was parked.
    pub result: String,
    /// Frontend: the client runs the call and sends its result in a later
    /// run. Set only at dispatch: a call the runtime drops is not the
    /// client's.
    pub frontend: bool,
    /// Held: a call to a frontend tool, whose arguments wait for dispatch.
    pub held: bool,
}

/// Names a runtime call: sub-agents number their calls too.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct ToolCallKey {
    pub agent: String,
    pub id: String,
}

/// Tracks one kind of streamed message (text or reasoning).
#[derive(Debug, Clone, Default)]
pub struct StreamedMessage {
    open: bool,
    /// Source is the runtime message ID of the open message.
    source: String,
    id: String,
    /// Opened counts wire messages per runtime message ID: a message that
    /// resumes after a tool call needs a fresh wire ID.
    opened: HashMap<String, usize>,
}

impl StreamedMessage {
    /// Reports whether `source` belongs to the open message.
    pub fn continues(&self, source: &str) -> bool {
        self.open && self.source == source
    }

    /// Opens a new wire message for `source` and returns its ID.
    pub fn begin(&mut self, source: &str, suffix: &str) -> String {
        let mut base = if source.is_empty() {
            Uuid::new_v4().to_string()
        } else {
            source.to_string()
        };
        base.push_str(suffix);
        let n = self.opened.entry(base.clone()).or_insert(0);
        *n += 1;
        let id = if *n > 1 {
            format!("{base}-{n}")
        } else {
            base.clone()
        };
        self.open = true;
        self.source = source.to_string();
        self.id = id.clone();
        id
    }
}

/// The tool call state a resumed run inherits: the calls that have no result
/// yet, and the wire IDs already used.
#[derive(Debug, Clone, Default)]
pub struct PausedCalls {
    pub pending: Vec<Invocation>,
    pub wire_ids: Vec<String>,
}

impl PausedCalls {
    /// Keeps the result of a pending call that ran, from the events of its
    /// parked run as it is drained.
    pub fn record(&mut self, event: &RtEvent) {
        match event {
            RtEvent::ToolCall { ctx, tool_call, .. } => {
                if let Some(call) = self.call_mut(&ctx.agent_name, &tool_call.id) {
                    call.running = true;
                }
            }
            RtEvent::ToolCallResponse {
                ctx,
                tool_call_id,
                response,
                ..
            } => {
                // A call that never ran only gets the runtime's cancellation.
                if let Some(call) = self.call_mut(&ctx.agent_name, tool_call_id) {
                    if call.running {
                        call.result = if response.is_empty() {
                            EMPTY_TOOL_RESULT.to_string()
                        } else {
                            response.clone()
                        };
                    }
                }
            }
            _ => {}
        }
    }

    fn call_mut(&mut self, agent: &str, id: &str) -> Option<&mut Invocation> {
        self.pending
            .iter_mut()
            .find(|call| call.key.agent == agent && call.key.id == id && call.result.is_empty())
    }
}

/// Stores the calls of the run before its terminal event, so a later run maps
/// the wire IDs the client answers. `None` stores nothing.
pub type SaveCalls = Arc<dyn Fn(Vec<CallRecord>) -> Result<(), String> + Send + Sync>;

/// Keeps the stream well formed: everything started is ended before the
/// terminal event, and nothing follows it.
pub struct Translator {
    /// Session is the session of the run: sub-sessions report events too.
    session_id: String,
    thread_id: String,
    run_id: String,

    started: bool,
    done: bool,
    /// Abandoning answers the inherited calls as soon as the run starts.
    abandoning: bool,
    /// Last error is reported when the run stops: not every error ends a run.
    last_error: Option<RtEvent>,
    /// Warnings are sent once the run starts: of those about the input, the
    /// first MAX_WARNINGS, then the count of the others.
    warnings: Vec<RtEvent>,
    input_warnings: usize,
    omitted_warnings: usize,

    text: StreamedMessage,
    reasoning: StreamedMessage,

    /// Tool calls holds the latest invocation of each runtime call, as an
    /// index into `calls`.
    tool_calls: HashMap<ToolCallKey, usize>,
    /// Calls lists the invocations in the order they started.
    calls: Vec<Invocation>,
    wire_ids: HashSet<String>,
    steps: Vec<String>,

    /// Resolved are frontend calls of the paused run whose result the resume
    /// stored: their dispatch streams nothing.
    resolved: HashSet<ToolCallKey>,
    /// On start are results the server stored before the run, streamed first
    /// (indices into `calls`).
    on_start: Vec<usize>,

    save_calls: Option<SaveCalls>,
    saved: bool,

    /// State streams the shared state's changes; `None` streams none.
    state: Option<Arc<SharedState>>,

    /// Usage sums the model responses of the run, for its terminal event.
    usage: RunUsage,
}

// `SaveCalls` is a boxed closure with no `Debug`.
impl std::fmt::Debug for Translator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Translator")
            .field("session_id", &self.session_id)
            .field("thread_id", &self.thread_id)
            .field("run_id", &self.run_id)
            .field("started", &self.started)
            .field("done", &self.done)
            .field("calls", &self.calls)
            .field("steps", &self.steps)
            .finish_non_exhaustive()
    }
}

impl Translator {
    /// Go `newTranslator`.
    pub fn new(session_id: &str, thread_id: &str, run_id: &str) -> Self {
        Self {
            session_id: session_id.to_string(),
            thread_id: thread_id.to_string(),
            run_id: run_id.to_string(),
            started: false,
            done: false,
            abandoning: false,
            last_error: None,
            warnings: Vec::new(),
            input_warnings: 0,
            omitted_warnings: 0,
            text: StreamedMessage::default(),
            reasoning: StreamedMessage::default(),
            tool_calls: HashMap::new(),
            calls: Vec::new(),
            wire_ids: HashSet::new(),
            steps: Vec::new(),
            resolved: HashSet::new(),
            on_start: Vec::new(),
            save_calls: None,
            saved: false,
            state: None,
            usage: RunUsage::default(),
        }
    }

    /// Sets the shared state whose changes the run streams.
    pub fn set_state(&mut self, state: Arc<SharedState>) {
        self.state = Some(state);
    }

    /// Sets the store of the run's streamed calls.
    pub fn set_save_calls(&mut self, save: SaveCalls) {
        self.save_calls = Some(save);
    }

    /// Go `newResumeTranslator`: continues a run paused on an interrupt for
    /// the call `resumed` (a wire ID). Its pending tool calls were streamed
    /// by the interrupted run: only their results follow.
    pub fn new_resume(
        session_id: &str,
        thread_id: &str,
        run_id: &str,
        paused: PausedCalls,
        resumed: &str,
    ) -> Self {
        let mut t = Self::new(session_id, thread_id, run_id);
        for id in paused.wire_ids {
            t.wire_ids.insert(id);
        }
        for p in paused.pending {
            if p.frontend {
                // The client answers it with the resume: no result streams.
                let key = p.key.clone();
                t.resolved.insert(key);
                t.calls.push(Invocation {
                    key: p.key,
                    id: p.id,
                    state: ToolCallState::Answered,
                    frontend: true,
                    ..Invocation::default()
                });
                continue;
            }
            let running = p.running || p.id == resumed;
            let call = Invocation {
                key: p.key,
                id: p.id,
                state: ToolCallState::Ended,
                running,
                result: p.result,
                ..Invocation::default()
            };
            let idx = t.calls.len();
            t.tool_calls.insert(call.key.clone(), idx);
            t.calls.push(call);
        }
        t
    }

    /// Go `newAbandonTranslator`: starts a run on a thread whose interrupted
    /// run ended without a resume: the calls it left pending are answered
    /// first.
    pub fn new_abandon(
        session_id: &str,
        thread_id: &str,
        run_id: &str,
        paused: PausedCalls,
    ) -> Self {
        let mut t = Self::new_resume(session_id, thread_id, run_id, paused, "");
        t.abandoning = true;
        for call in &mut t.calls {
            if call.frontend {
                // Still the client's to answer, unless the run stores a result.
                call.state = ToolCallState::Ended;
            }
        }
        t
    }

    /// Go `stored`: streams the answers stored before the run: the client's
    /// need no result, the calls it left get theirs.
    pub fn stored(&mut self, a: &Answers) {
        for w in &a.warnings {
            self.warn_input(w);
        }
        for wire in &a.answered {
            if let Some(idx) = self.calls.iter().position(|c| &c.id == wire) {
                self.calls[idx].state = ToolCallState::Answered;
            }
        }
        for p in &a.unanswered {
            self.answer_on_start(&p.wire, &p.agent, &p.id, UNANSWERED_TOOL_RESULT);
        }
        for p in &a.restream {
            let result = p.result.clone();
            self.answer_on_start(&p.wire, &p.agent, &p.id, &result);
        }
    }

    /// Go `answerOnStart`: streams `content` as the result of the call
    /// `wire`, stored before the run: a call of the paused run, or of an
    /// earlier run on the thread.
    fn answer_on_start(&mut self, wire: &str, agent: &str, id: &str, content: &str) {
        let idx = match self.calls.iter().position(|c| c.id == wire) {
            Some(idx) => idx,
            None => {
                // Not in tool_calls: the runtime may reuse its ID in this run.
                self.wire_ids.insert(wire.to_string());
                let idx = self.calls.len();
                self.calls.push(Invocation {
                    key: ToolCallKey {
                        agent: agent.to_string(),
                        id: id.to_string(),
                    },
                    id: wire.to_string(),
                    ..Invocation::default()
                });
                idx
            }
        };
        self.calls[idx].state = ToolCallState::Ended;
        self.calls[idx].result = content.to_string();
        self.on_start.push(idx);
    }

    /// Go `paused`: returns what a resumed run inherits.
    pub fn paused(&self) -> PausedCalls {
        let mut out = PausedCalls::default();
        for call in &self.calls {
            if call.state != ToolCallState::Answered {
                out.pending.push(call.clone());
            }
        }
        out.wire_ids = self.wire_ids.iter().cloned().collect();
        out
    }

    /// Go `wireID`: returns the ID the client sees for a runtime call.
    pub fn wire_id(&self, agent: &str, id: &str) -> String {
        self.tool_calls
            .get(&ToolCallKey {
                agent: agent.to_string(),
                id: id.to_string(),
            })
            .map(|&idx| self.calls[idx].id.clone())
            .unwrap_or_else(|| id.to_string())
    }

    /// Go `unansweredCalls`: counts the calls that still have a result to
    /// report: those that run, and those that have yet to.
    pub fn unanswered_calls(&self) -> (usize, usize) {
        let mut running = 0;
        let mut idle = 0;
        for call in &self.calls {
            if call.state == ToolCallState::Answered || call.frontend {
                continue;
            }
            if call.running {
                running += 1;
            } else {
                idle += 1;
            }
        }
        (running, idle)
    }

    /// Go `terminated`: reports whether RUN_FINISHED or RUN_ERROR was produced.
    pub fn terminated(&self) -> bool {
        self.done
    }

    /// Go `translate`: returns the AG-UI events for one runtime event.
    pub fn translate(&mut self, event: RtEvent) -> Vec<Event> {
        if self.done {
            return Vec::new();
        }

        let mut out: Vec<Event> = Vec::new();
        match &event {
            RtEvent::StreamStarted { session_id, .. } if session_id == &self.session_id => {
                out = self.start(out);
            }

            RtEvent::StreamStopped {
                session_id,
                reason,
                finish_reason,
                ..
            } => {
                if session_id != &self.session_id {
                    return out;
                }
                out = self.stop(reason, finish_reason.clone());
            }

            RtEvent::Error { session_id, .. } => {
                // A sub-agent failure is reported to its parent as a tool result.
                if !session_id.is_empty() && session_id != &self.session_id {
                    return out;
                }
                self.last_error = Some(event.clone());
            }

            RtEvent::AgentChoice {
                content,
                message_id,
                ..
            } => {
                if content.is_empty() {
                    return out;
                }
                let started = self.start(out);
                out = self.close_reasoning(started);
                if !self.text.continues(message_id) {
                    out = self.close_text(out);
                    let mut evt = TextMessageStartEvent::new(self.text.begin(message_id, ""));
                    evt.role = Some("assistant".into());
                    out.push(Event::TextMessageStart(evt));
                }
                out.push(Event::TextMessageContent(TextMessageContentEvent::new(
                    self.text.id.clone(),
                    content.clone(),
                )));
            }

            RtEvent::AgentChoiceReasoning {
                content,
                message_id,
                ..
            } => {
                if content.is_empty() {
                    return out;
                }
                let started = self.start(out);
                out = self.close_text(started);
                if !self.reasoning.continues(message_id) {
                    out = self.close_reasoning(out);
                    let id = self.reasoning.begin(message_id, "-reasoning");
                    out.push(Event::ReasoningStart(ReasoningStartEvent::new(id.clone())));
                    out.push(Event::ReasoningMessageStart(
                        ReasoningMessageStartEvent::new(id, "reasoning"),
                    ));
                }
                out.push(Event::ReasoningMessageContent(
                    ReasoningMessageContentEvent::new(self.reasoning.id.clone(), content.clone()),
                ));
            }

            RtEvent::AgentChoiceReasoningReset { .. } => {
                out = self.close_reasoning(out);
            }

            RtEvent::PartialToolCall {
                ctx,
                tool_call,
                tool_definition,
            } => {
                let id = &tool_call.id;
                if id.is_empty() {
                    return out;
                }
                let call_idx = match self.invocation(&ctx.agent_name, id) {
                    Some(idx) => idx,
                    None => {
                        let (o, idx) = self.start_tool_call(
                            out,
                            &ctx.agent_name,
                            id,
                            &tool_call.function.name,
                        );
                        out = o;
                        idx
                    }
                };
                // A frontend call's arguments wait for dispatch: hooks may
                // rewrite them.
                if tool_definition.as_ref().is_some_and(|d| d.client_executed) {
                    self.calls[call_idx].held = true;
                }
                if self.calls[call_idx].state == ToolCallState::Open
                    && !self.calls[call_idx].held
                    && !tool_call.function.arguments.is_empty()
                {
                    out.push(Event::ToolCallArgs(ToolCallArgsEvent::new(
                        self.calls[call_idx].id.clone(),
                        tool_call.function.arguments.clone(),
                    )));
                }
            }

            RtEvent::ToolCall {
                ctx,
                tool_call,
                tool_definition,
            } => {
                let key = ToolCallKey {
                    agent: ctx.agent_name.clone(),
                    id: tool_call.id.clone(),
                };
                if self.resolved.remove(&key) {
                    return out;
                }
                if let Some(idx) = self.invocation(&key.agent, &key.id) {
                    if self.calls[idx].held
                        && self.calls[idx].state == ToolCallState::Open
                        && !tool_call.function.arguments.is_empty()
                    {
                        // The arguments the hooks let through, the only ones
                        // the client sees.
                        out.push(Event::ToolCallArgs(ToolCallArgsEvent::new(
                            self.calls[idx].id.clone(),
                            tool_call.function.arguments.clone(),
                        )));
                    }
                }
                out.extend(self.dispatch_tool_call(&key.agent, tool_call));
                if let Some(idx) = self.invocation(&key.agent, &key.id) {
                    self.calls[idx].frontend = tool_definition.client_executed;
                    self.calls[idx].running = !tool_definition.client_executed;
                }
            }

            RtEvent::ToolCallConfirmation { ctx, tool_call, .. } => {
                // The call that asks for approval is the one the client sees.
                out = self.dispatch_tool_call(&ctx.agent_name, tool_call);
            }

            RtEvent::ToolCallsRetracted {
                ctx, tool_call_ids, ..
            } => {
                // A client counts a call without a result as pending.
                for id in tool_call_ids {
                    if let Some(idx) = self.invocation(&ctx.agent_name, id) {
                        out = self.answer_tool_call(out, idx, RETRACTED_TOOL_RESULT);
                    }
                }
            }

            RtEvent::ToolCallResponse {
                ctx,
                tool_call_id,
                tool_definition,
                response,
                ..
            } => {
                let id = tool_call_id.as_str();
                if id.is_empty() {
                    return out;
                }
                let call_idx = match self.invocation(&ctx.agent_name, id) {
                    Some(idx) => idx,
                    None => {
                        let (o, idx) =
                            self.start_tool_call(out, &ctx.agent_name, id, &tool_definition.name);
                        out = o;
                        idx
                    }
                };
                out = self.end_tool_call(out, call_idx);
                // A change streams before the result of the call that made it,
                // after those applied before it.
                if let Some(seq) = self.change_of(id) {
                    out = self.flush_state(out, seq);
                }
                let content = if response.is_empty() {
                    EMPTY_TOOL_RESULT
                } else {
                    response.as_str()
                };
                out = self.answer_tool_call(out, call_idx, content);
            }

            RtEvent::AgentSwitching {
                switching,
                from_agent,
                to_agent,
                ..
            } => {
                if *switching {
                    if to_agent.is_empty() || self.steps.iter().any(|s| s == to_agent) {
                        return out;
                    }
                    let started = self.start(out);
                    out = self.close_messages(started);
                    self.steps.push(to_agent.clone());
                    out.push(Event::StepStarted(StepStartedEvent::new(to_agent.clone())));
                } else {
                    out = self.finish_step(out, from_agent);
                }
            }

            RtEvent::TokenUsage { .. } => {
                self.usage.add(&event);
                out = self.custom(event.kind(), &event);
            }
            RtEvent::SessionSummary { .. } => {
                self.usage.add_compaction(&event);
            }
            RtEvent::EvaluationUsage { .. } => {
                self.usage.add_evaluation(&event);
            }
            RtEvent::Warning { .. }
            | RtEvent::SessionTitle { .. }
            | RtEvent::ModelFallback { .. } => {
                out = self.custom(event.kind(), &event);
            }

            _ => {}
        }
        out
    }

    /// Starts the wire run before runtime events arrive.
    pub(crate) fn begin(&mut self) -> Vec<Event> {
        self.start(Vec::new())
    }

    /// Queues a warning earned while decoding the request.
    pub(crate) fn add_input_warning(&mut self, message: &str) {
        self.warn_input(message);
    }

    /// Adds warnings omitted by the bounded input decoder.
    pub(crate) fn add_omitted_input_warnings(&mut self, omitted: usize) {
        self.omitted_warnings += omitted;
    }

    /// Go `warn`: a server notice, not bounded like the input's warnings.
    pub(crate) fn add_warning(&mut self, message: &str) {
        self.warn(message);
    }

    /// Go `trackCalls`' `wireIDs` half: IDs the thread already used, which a
    /// call of this run must not take.
    pub(crate) fn reserve_wire_ids(&mut self, ids: impl IntoIterator<Item = String>) {
        self.wire_ids.extend(ids);
    }

    /// Go `invocation`: whether the runtime call is streamed and unanswered.
    pub(crate) fn invocation_pending(&self, agent: &str, id: &str) -> bool {
        self.tool_calls
            .get(&ToolCallKey {
                agent: agent.to_string(),
                id: id.to_string(),
            })
            .is_some_and(|&idx| self.calls[idx].state != ToolCallState::Answered)
    }

    /// Go `finish`, for a run no runtime produces (`writeAbandoned`).
    pub(crate) fn finish_run(&mut self) -> Vec<Event> {
        self.finish()
    }

    /// Go `end`: terminates a run whose event stream closed without a stop event.
    pub fn end(&mut self, canceled: bool) -> Vec<Event> {
        if self.done {
            return Vec::new();
        }
        if canceled {
            return self.fail("run canceled", ERROR_CODE_CANCELED);
        }
        if self.last_error.is_some() {
            return self.fail_with_last_error("", ERROR_CODE_FAILED);
        }
        self.fail("run ended without reporting its outcome", ERROR_CODE_FAILED)
    }

    /// Go `stop`: terminates the run for the reason the runtime gave.
    fn stop(&mut self, reason: &str, finish_reason: Option<FinishReason>) -> Vec<Event> {
        if reason == TURN_END_REASON_CANCELED {
            return self.fail("run canceled", ERROR_CODE_CANCELED);
        }
        if reason == TURN_END_REASON_ERROR {
            return self.fail_with_last_error("run failed", ERROR_CODE_FAILED);
        }
        if reason == TURN_END_REASON_NORMAL || reason == TURN_END_REASON_CLIENT_TOOL_CALLS {
            // The runtime ends a truncated or refused answer as a normal turn.
            match finish_reason {
                Some(FinishReason::Length) => {
                    return self.fail(
                        "the model reached its output token limit: the answer is incomplete",
                        ERROR_CODE_LENGTH,
                    );
                }
                Some(FinishReason::Refusal) => {
                    return self.fail("the model refused to answer", ERROR_CODE_REFUSAL);
                }
                _ => return self.finish(),
            }
        }
        if reason.is_empty() {
            // No turn ran: a cached answer, or a failure before the first turn.
            if self.last_error.is_some() {
                return self.fail_with_last_error("", ERROR_CODE_FAILED);
            }
            return self.finish();
        }
        // The run was cut short: iteration or budget limit, hook, loop detection.
        self.fail_with_last_error(&format!("run stopped: {reason}"), reason)
    }

    /// Go `start`: emits RUN_STARTED and the queued warnings, then the
    /// inherited and stored call results.
    fn start(&mut self, mut out: Vec<Event>) -> Vec<Event> {
        if self.started {
            return out;
        }
        self.started = true;
        out.push(Event::RunStarted(run_started_event(
            self.thread_id.clone(),
            self.run_id.clone(),
        )));
        if self.omitted_warnings > 0 {
            let omitted = format!("{} more warning(s) omitted", self.omitted_warnings);
            self.warn(&omitted);
            self.omitted_warnings = 0;
        }
        for w in &self.warnings {
            out.push(Event::Custom(CustomEvent::new(
                format!("{CUSTOM_EVENT_PREFIX}{}", w.kind()),
                serde_json::to_value(w).expect("runtime events serialize"),
            )));
        }
        if self.abandoning {
            let n = self.calls.len();
            for idx in 0..n {
                if self.calls[idx].frontend && self.calls[idx].result.is_empty() {
                    continue;
                }
                let result = if self.calls[idx].result.is_empty() {
                    ABANDONED_TOOL_RESULT.to_string()
                } else {
                    self.calls[idx].result.clone()
                };
                out = self.answer_tool_call(out, idx, &result);
            }
        }
        for idx in self.on_start.clone() {
            let result = self.calls[idx].result.clone();
            out = self.answer_tool_call(out, idx, &result);
        }
        out
    }

    /// Go `finish`: RUN_FINISHED with the run's usage, after every call the
    /// run streamed has its result.
    fn finish(&mut self) -> Vec<Event> {
        let mut out = self.start(Vec::new());
        out = self.close_messages(out);
        let mut out = self.flush_state(out, i64::MAX);
        // A successful run leaves no call for the client to answer but its own.
        let mut pending: Vec<String> = Vec::new();
        let mut idx = 0;
        while idx < self.calls.len() {
            if self.calls[idx].frontend && self.calls[idx].state != ToolCallState::Answered {
                pending.push(self.calls[idx].id.clone());
                idx += 1;
                continue;
            }
            out = self.answer_tool_call(out, idx, MISSING_TOOL_RESULT);
            idx += 1;
        }
        if self.save().is_err() {
            // The next run could not map the answers: the run did not succeed.
            out.extend(self.fail(
                "failed to store the tool calls of the run",
                ERROR_CODE_FAILED,
            ));
            return out;
        }
        out = self.close_all(out);
        // The run went on after this error.
        if let Some(e) = self.last_error.clone() {
            out.push(Event::Custom(CustomEvent::new(
                format!("{CUSTOM_EVENT_PREFIX}{}", e.kind()),
                serde_json::to_value(&e).expect("runtime events serialize"),
            )));
        }
        self.done = true;
        let mut evt = RunFinishedEvent::new(self.thread_id.clone(), self.run_id.clone());
        evt.usage = self.usage.entries();
        if !pending.is_empty() {
            evt.outcome = Some(RunFinishedOutcome::success(pending));
        }
        out.push(Event::RunFinished(evt));
        out
    }

    /// Go `save`: stores the calls the run streamed, if it streamed any, once.
    fn save(&mut self) -> Result<(), String> {
        let Some(save) = self.save_calls.clone() else {
            return Ok(());
        };
        if self.calls.is_empty() || self.saved {
            return Ok(());
        }
        self.saved = true;
        let records: Vec<CallRecord> = self
            .calls
            .iter()
            .map(|c| CallRecord {
                wire: c.id.clone(),
                agent: c.key.agent.clone(),
                id: c.key.id.clone(),
                frontend: c.frontend,
            })
            .collect();
        save(records)
    }

    /// Go `interrupt`: ends the run paused on `interrupts`. Its pending tool
    /// calls are ended but get no result: the resumed run sends them.
    pub fn interrupt(&mut self, interrupts: Vec<Interrupt>) -> Vec<Event> {
        let mut out = self.start(Vec::new());
        out = self.close_all(out);
        let mut out = self.flush_state(out, i64::MAX);
        if let Err(e) = self.save() {
            // The answers to its frontend calls could not be mapped after a restart.
            tracing::warn!(
                thread_id = %self.thread_id,
                error = %e,
                "Failed to store the AG-UI tool calls of an interrupted run"
            );
        }
        if let Some(e) = self.last_error.clone() {
            out.push(Event::Custom(CustomEvent::new(
                format!("{CUSTOM_EVENT_PREFIX}{}", e.kind()),
                serde_json::to_value(&e).expect("runtime events serialize"),
            )));
        }
        self.done = true;
        let mut evt = RunFinishedEvent::new(self.thread_id.clone(), self.run_id.clone());
        evt.outcome = Some(RunFinishedOutcome::interrupt(interrupts));
        evt.usage = self.usage.entries();
        out.push(Event::RunFinished(evt));
        out
    }

    /// Go `fail`: RUN_ERROR, after the run's calls are stored and closed.
    fn fail(&mut self, message: &str, code: &str) -> Vec<Event> {
        // The client keeps the calls it saw, and may send their results again.
        if let Err(e) = self.save() {
            tracing::warn!(
                thread_id = %self.thread_id,
                error = %e,
                "Failed to store the AG-UI tool calls of a failed run"
            );
        }
        let mut out = self.start(Vec::new());
        out = self.close_all(out);
        let mut out = self.flush_state(out, i64::MAX);
        self.done = true;
        let mut evt = RunErrorEvent::new(message);
        evt.code = Some(code.to_string());
        evt.run_id = self.run_id.clone();
        evt.usage = self.usage.entries();
        out.push(Event::RunError(evt));
        out
    }

    /// Go `failWithLastError`: prefers the runtime's own error over the defaults.
    fn fail_with_last_error(&mut self, message: &str, code: &str) -> Vec<Event> {
        let mut message = message.to_string();
        let mut code = code.to_string();
        if let Some(RtEvent::Error { error, code: c, .. }) = &self.last_error {
            if !error.is_empty() {
                message = error.clone();
            }
            if !c.is_empty() {
                code = c.clone();
            }
        }
        if message.is_empty() {
            message = "run failed".to_string();
        }
        self.fail(&message, &code)
    }

    /// Go `closeAll`: closes the open messages, calls and steps.
    fn close_all(&mut self, mut out: Vec<Event>) -> Vec<Event> {
        out = self.close_messages(out);
        let n = self.calls.len();
        for idx in 0..n {
            out = self.end_tool_call(out, idx);
        }
        while let Some(name) = self.steps.last().cloned() {
            out = self.finish_step(out, &name);
        }
        out
    }

    /// Go `changeOf`: returns the pending state change of the call `id`, if any.
    fn change_of(&self, call_id: &str) -> Option<i64> {
        self.state.as_ref().and_then(|s| s.change_of(call_id))
    }

    /// Go `flushState`: streams the state changes up to the change `up_to`, in order.
    fn flush_state(&mut self, mut out: Vec<Event>, up_to: i64) -> Vec<Event> {
        let Some(state) = self.state.clone() else {
            return out;
        };
        out.extend(state_events(&state.take(up_to)));
        out
    }

    /// Go `delivered`: tells the state that `ev`, if it is one of its changes,
    /// was written: a change that was not is streamed again by the resume of a
    /// paused run.
    pub fn delivered(&self, ev: &Event) {
        let Some(state) = &self.state else {
            return;
        };
        if ev.kind() == EVENT_TYPE_STATE_DELTA || ev.kind() == EVENT_TYPE_STATE_SNAPSHOT {
            state.delivered();
        }
    }

    /// Go `warnInput`: warns about the input. A client chooses how many
    /// messages and parts are dropped: past the bound they are counted, and
    /// leave room for the server's own notices.
    fn warn_input(&mut self, message: &str) {
        if self.input_warnings >= MAX_WARNINGS {
            self.omitted_warnings += 1;
            return;
        }
        self.input_warnings += 1;
        self.warn(message);
    }

    /// Go `warn`: queues a warning about the run's input.
    fn warn(&mut self, message: &str) {
        self.warnings.push(RtEvent::Warning {
            ctx: AgentContext::new(""),
            message: message.to_string(),
            session_id: self.session_id.clone(),
        });
    }

    /// Go `custom`: a namespaced runtime event, after the run has started.
    fn custom(&mut self, name: &str, event: &RtEvent) -> Vec<Event> {
        let mut out = self.start(Vec::new());
        out.push(Event::Custom(CustomEvent::new(
            format!("{CUSTOM_EVENT_PREFIX}{name}"),
            serde_json::to_value(event).expect("runtime events serialize"),
        )));
        out
    }

    /// Go `closeMessages`: closes the open text and reasoning messages.
    fn close_messages(&mut self, out: Vec<Event>) -> Vec<Event> {
        let out = self.close_text(out);
        self.close_reasoning(out)
    }

    /// Go `closeText`.
    fn close_text(&mut self, mut out: Vec<Event>) -> Vec<Event> {
        if !self.text.open {
            return out;
        }
        self.text.open = false;
        out.push(Event::TextMessageEnd(TextMessageEndEvent::new(
            self.text.id.clone(),
        )));
        out
    }

    /// Go `closeReasoning`.
    fn close_reasoning(&mut self, mut out: Vec<Event>) -> Vec<Event> {
        if !self.reasoning.open {
            return out;
        }
        self.reasoning.open = false;
        out.push(Event::ReasoningMessageEnd(ReasoningMessageEndEvent::new(
            self.reasoning.id.clone(),
        )));
        out.push(Event::ReasoningEnd(ReasoningEndEvent::new(
            self.reasoning.id.clone(),
        )));
        out
    }

    /// Go `invocation`: returns the unanswered invocation of a runtime call, if any.
    fn invocation(&self, agent: &str, id: &str) -> Option<usize> {
        let idx = *self.tool_calls.get(&ToolCallKey {
            agent: agent.to_string(),
            id: id.to_string(),
        })?;
        if self.calls[idx].state == ToolCallState::Answered {
            None
        } else {
            Some(idx)
        }
    }

    /// Go `startToolCall`: opens the wire call for a runtime call. The SDK
    /// rejects a tool call without a name, so an unnamed one is called "tool".
    fn start_tool_call(
        &mut self,
        mut out: Vec<Event>,
        agent: &str,
        id: &str,
        name: &str,
    ) -> (Vec<Event>, usize) {
        let started = self.start(out);
        out = self.close_messages(started);
        let mut wire_id = id.to_string();
        let mut n = 2;
        while self.wire_ids.contains(&wire_id) {
            wire_id = format!("{id}-{n}");
            n += 1;
        }
        self.wire_ids.insert(wire_id.clone());
        let idx = self.calls.len();
        self.calls.push(Invocation {
            key: ToolCallKey {
                agent: agent.to_string(),
                id: id.to_string(),
            },
            id: wire_id.clone(),
            state: ToolCallState::Open,
            ..Invocation::default()
        });
        self.tool_calls.insert(self.calls[idx].key.clone(), idx);
        let name = if name.is_empty() { "tool" } else { name };
        out.push(Event::ToolCallStart(ToolCallStartEvent::new(wire_id, name)));
        (out, idx)
    }

    /// Go `dispatchToolCall`: streams a call the model may not have streamed,
    /// and ends it.
    fn dispatch_tool_call(&mut self, agent: &str, tc: &ToolCall) -> Vec<Event> {
        if tc.id.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let call_idx = if let Some(idx) = self.invocation(agent, &tc.id) {
            idx
        } else {
            let (o, idx) = self.start_tool_call(out, agent, &tc.id, &tc.function.name);
            out = o;
            if !tc.function.arguments.is_empty() {
                out.push(Event::ToolCallArgs(ToolCallArgsEvent::new(
                    self.calls[idx].id.clone(),
                    tc.function.arguments.clone(),
                )));
            }
            idx
        };
        self.end_tool_call(out, call_idx)
    }

    /// Go `endToolCall`.
    fn end_tool_call(&mut self, mut out: Vec<Event>, call_idx: usize) -> Vec<Event> {
        if self.calls[call_idx].state != ToolCallState::Open {
            return out;
        }
        self.calls[call_idx].state = ToolCallState::Ended;
        out.push(Event::ToolCallEnd(ToolCallEndEvent::new(
            self.calls[call_idx].id.clone(),
        )));
        out
    }

    /// Go `answerToolCall`: ends the call and gives it its only result.
    fn answer_tool_call(
        &mut self,
        mut out: Vec<Event>,
        call_idx: usize,
        content: &str,
    ) -> Vec<Event> {
        // A resumed run may begin with the result of its paused call.
        let started = self.start(out);
        out = self.end_tool_call(started, call_idx);
        if self.calls[call_idx].state != ToolCallState::Ended {
            return out;
        }
        self.calls[call_idx].state = ToolCallState::Answered;
        let id = self.calls[call_idx].id.clone();
        out.push(Event::ToolCallResult(ToolCallResultEvent::new(
            format!("{id}-result"),
            id,
            content,
        )));
        out
    }

    /// Go `finishStep`: ends `name` and the steps nested in it.
    fn finish_step(&mut self, mut out: Vec<Event>, name: &str) -> Vec<Event> {
        let Some(idx) = self.steps.iter().position(|s| s == name) else {
            return out;
        };
        out = self.close_messages(out);
        for i in (idx..self.steps.len()).rev() {
            out.push(Event::StepFinished(StepFinishedEvent::new(
                self.steps[i].clone(),
            )));
        }
        self.steps.truncate(idx);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agui::events::{
        Interrupt, EVENT_TYPE_CUSTOM, EVENT_TYPE_RUN_FINISHED, EVENT_TYPE_RUN_STARTED,
        EVENT_TYPE_STEP_FINISHED, EVENT_TYPE_STEP_STARTED, EVENT_TYPE_TEXT_MESSAGE_CONTENT,
        EVENT_TYPE_TEXT_MESSAGE_END, EVENT_TYPE_TEXT_MESSAGE_START, EVENT_TYPE_TOOL_CALL_ARGS,
        EVENT_TYPE_TOOL_CALL_END, EVENT_TYPE_TOOL_CALL_START, RUN_FINISHED_OUTCOME_INTERRUPT,
    };
    use pretty_assertions::assert_eq;
    use ruagent_core::tools::Tool;
    use ruagent_runtime::runtime::loop_steps::{
        ERROR_CODE_HOOK_BLOCKED, STREAM_STOP_REASON_MAX_ITERATIONS, TURN_END_REASON_CANCELED,
        TURN_END_REASON_ERROR,
    };
    use serde_json::Value;

    /// Go `render` (helpers_test.go): turns wire events into comparable lines
    /// such as "TEXT_MESSAGE_CONTENT delta=Hi messageId=m1". CUSTOM events,
    /// timestamps, the version declaration and token usage are dropped, and
    /// runtime-generated message IDs are replaced by m1, m2, ... in order of
    /// appearance.
    fn render(events: &[Event]) -> Vec<String> {
        let mut aliases: Vec<(String, String)> = Vec::new();
        let mut alias = |id: &str| -> String {
            if id.ends_with("-result") {
                return id.to_string();
            }
            let (base, suffix) = match id.strip_suffix("-reasoning") {
                Some(b) => (b, "-reasoning"),
                None => (id, ""),
            };
            if !aliases.iter().any(|(k, _)| k == base) {
                aliases.push((base.to_string(), format!("m{}", aliases.len() + 1)));
            }
            let mapped = aliases
                .iter()
                .find(|(k, _)| k == base)
                .expect("alias recorded")
                .1
                .clone();
            format!("{mapped}{suffix}")
        };

        let mut out = Vec::new();
        for event in events {
            if event.kind() == EVENT_TYPE_CUSTOM {
                continue;
            }
            let Value::Object(map) = serde_json::to_value(event).expect("events serialize") else {
                panic!("an event serializes as an object");
            };
            let mut keys: Vec<String> = map
                .keys()
                .filter(|k| {
                    k.as_str() != "type"
                        && k.as_str() != "timestamp"
                        && k.as_str() != "protocolVersion"
                        && k.as_str() != "usage"
                })
                .cloned()
                .collect();
            keys.sort();
            let mut line = event.kind().to_string();
            for key in keys {
                let value = match map.get(key.as_str()) {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    Some(Value::Bool(b)) => b.to_string(),
                    Some(Value::Null) => "<null>".to_string(),
                    Some(other) => other.to_string(),
                    None => String::new(),
                };
                let value = if key == "messageId" {
                    alias(&value)
                } else {
                    value
                };
                line.push(' ');
                line.push_str(&key);
                line.push('=');
                line.push_str(&value);
            }
            out.push(line);
        }
        out
    }

    /// Go `translateAll` minus `validateSequence`: the Rust port has no SDK
    /// sequence validator (deferred, recorded in the ledger); the rendered
    /// lines carry the same check.
    fn translate_all(tr: &mut Translator, events: Vec<RtEvent>) -> Vec<String> {
        let mut out = Vec::new();
        for event in events {
            out.extend(tr.translate(event));
        }
        render(&out)
    }

    /// Go `partial`.
    fn partial(id: &str, name: &str, args: &str) -> RtEvent {
        RtEvent::partial_tool_call(ToolCall::function(id, name, args), Tool::default(), "root")
    }

    fn tool(name: &str) -> Tool {
        Tool {
            name: name.to_string(),
            ..Tool::default()
        }
    }

    fn session_title() -> RtEvent {
        RtEvent::SessionTitle {
            ctx: AgentContext::new(""),
            session_id: "session".into(),
            title: "A title".into(),
            version: 0,
            source: String::new(),
        }
    }

    fn reasoning_reset(agent: &str, session: &str, message_id: &str) -> RtEvent {
        RtEvent::AgentChoiceReasoningReset {
            ctx: AgentContext::new(agent),
            session_id: session.into(),
            message_id: message_id.into(),
        }
    }

    fn stopped_with_finish(reason: &str, finish: FinishReason) -> RtEvent {
        RtEvent::StreamStopped {
            ctx: AgentContext::new("root"),
            stream_id: String::new(),
            session_id: "session".into(),
            reason: reason.into(),
            finish_reason: Some(finish),
        }
    }

    #[test]
    fn message_boundaries_follow_message_id() {
        // Go TestTranslator_MessageBoundariesFollowMessageID.
        let mut tr = Translator::new("session", "thread", "run");
        let got = translate_all(
            &mut tr,
            vec![
                RtEvent::stream_started("session", "root"),
                RtEvent::agent_choice("root", "session", "a", "msg-1"),
                RtEvent::agent_choice("root", "session", "", "msg-1"),
                RtEvent::agent_choice("root", "session", "b", "msg-2"),
                // Text of the same message after a tool call needs a new wire message.
                partial("call-1", "lookup", ""),
                RtEvent::agent_choice("root", "session", "c", "msg-2"),
                RtEvent::stream_stopped("session", "root", TURN_END_REASON_NORMAL, None),
                RtEvent::agent_choice("root", "session", "late", "msg-3"),
            ],
        );

        assert_eq!(
            got,
            vec![
                "RUN_STARTED runId=run threadId=thread",
                "TEXT_MESSAGE_START messageId=m1 role=assistant",
                "TEXT_MESSAGE_CONTENT delta=a messageId=m1",
                "TEXT_MESSAGE_END messageId=m1",
                "TEXT_MESSAGE_START messageId=m2 role=assistant",
                "TEXT_MESSAGE_CONTENT delta=b messageId=m2",
                "TEXT_MESSAGE_END messageId=m2",
                "TOOL_CALL_START toolCallId=call-1 toolCallName=lookup",
                "TEXT_MESSAGE_START messageId=m3 role=assistant",
                "TEXT_MESSAGE_CONTENT delta=c messageId=m3",
                "TEXT_MESSAGE_END messageId=m3",
                "TOOL_CALL_END toolCallId=call-1",
                "TOOL_CALL_RESULT content=(no result) messageId=call-1-result role=tool toolCallId=call-1",
                "RUN_FINISHED runId=run threadId=thread",
            ]
        );
    }

    #[test]
    fn tool_call_variants() {
        // Go TestTranslator_ToolCallVariants.
        let mut tr = Translator::new("session", "thread", "run");
        let got = translate_all(
            &mut tr,
            vec![
                // A provider that does not stream tool calls.
                RtEvent::tool_call(
                    ToolCall::function("whole", "lookup", "{\"a\":1}"),
                    Tool::default(),
                    "root",
                ),
                RtEvent::tool_call_response("whole", Tool::default(), None, "", "root"),
                // A streamed call the model then retracts.
                partial("retracted", "lookup", "{"),
                RtEvent::tool_calls_retracted(
                    vec!["retracted".to_string(), "unknown".to_string()],
                    "root",
                ),
                // The runtime drops a retracted call: its ID now names a new call.
                partial("retracted", "lookup", "{}"),
                RtEvent::tool_call_response("retracted", tool("lookup"), None, "done", "root"),
                // A result without any announced call.
                RtEvent::tool_call_response("orphan", tool("lookup"), None, "ok", "root"),
                RtEvent::stream_stopped("session", "root", TURN_END_REASON_NORMAL, None),
            ],
        );

        assert_eq!(
            got,
            vec![
                "RUN_STARTED runId=run threadId=thread",
                "TOOL_CALL_START toolCallId=whole toolCallName=lookup",
                "TOOL_CALL_ARGS delta={\"a\":1} toolCallId=whole",
                "TOOL_CALL_END toolCallId=whole",
                "TOOL_CALL_RESULT content=(no output) messageId=whole-result role=tool toolCallId=whole",
                "TOOL_CALL_START toolCallId=retracted toolCallName=lookup",
                "TOOL_CALL_ARGS delta={ toolCallId=retracted",
                "TOOL_CALL_END toolCallId=retracted",
                "TOOL_CALL_RESULT content=(retracted: the call was not executed) messageId=retracted-result role=tool toolCallId=retracted",
                "TOOL_CALL_START toolCallId=retracted-2 toolCallName=lookup",
                "TOOL_CALL_ARGS delta={} toolCallId=retracted-2",
                "TOOL_CALL_END toolCallId=retracted-2",
                "TOOL_CALL_RESULT content=done messageId=retracted-2-result role=tool toolCallId=retracted-2",
                "TOOL_CALL_START toolCallId=orphan toolCallName=lookup",
                "TOOL_CALL_END toolCallId=orphan",
                "TOOL_CALL_RESULT content=ok messageId=orphan-result role=tool toolCallId=orphan",
                "RUN_FINISHED runId=run threadId=thread",
            ]
        );
    }

    // Agents number their calls independently: a sub-agent can reuse the ID of
    // the parent call that is still waiting for it.
    #[test]
    fn sub_agent_reuses_an_open_call_id() {
        // Go TestTranslator_SubAgentReusesAnOpenCallID.
        let mut tr = Translator::new("session", "thread", "run");
        let got = translate_all(
            &mut tr,
            vec![
                RtEvent::tool_call(
                    ToolCall::function("call_0", "transfer_task", ""),
                    Tool::default(),
                    "root",
                ),
                RtEvent::tool_call(
                    ToolCall::function("call_0", "lookup", ""),
                    Tool::default(),
                    "helper",
                ),
                RtEvent::tool_call_response("call_0", tool("lookup"), None, "sunny", "helper"),
                RtEvent::tool_call_response("call_0", tool("transfer_task"), None, "done", "root"),
                RtEvent::stream_stopped("session", "root", TURN_END_REASON_NORMAL, None),
            ],
        );

        assert_eq!(
            got,
            vec![
                "RUN_STARTED runId=run threadId=thread",
                "TOOL_CALL_START toolCallId=call_0 toolCallName=transfer_task",
                "TOOL_CALL_END toolCallId=call_0",
                "TOOL_CALL_START toolCallId=call_0-2 toolCallName=lookup",
                "TOOL_CALL_END toolCallId=call_0-2",
                "TOOL_CALL_RESULT content=sunny messageId=call_0-2-result role=tool toolCallId=call_0-2",
                "TOOL_CALL_RESULT content=done messageId=call_0-result role=tool toolCallId=call_0",
                "RUN_FINISHED runId=run threadId=thread",
            ]
        );
    }

    // A client reports every call without a result as pending when a run succeeds.
    #[test]
    fn finished_run_leaves_no_pending_tool_call() {
        // Go TestTranslator_FinishedRunLeavesNoPendingToolCall.
        let mut tr = Translator::new("session", "thread", "run");
        let got = translate_all(
            &mut tr,
            vec![
                partial("open", "lookup", "{}"),
                RtEvent::tool_call(
                    ToolCall::function("dispatched", "lookup", ""),
                    Tool::default(),
                    "root",
                ),
                partial("retracted", "lookup", "{}"),
                RtEvent::tool_calls_retracted(vec!["retracted".to_string()], "root"),
                RtEvent::stream_stopped("session", "root", TURN_END_REASON_NORMAL, None),
            ],
        );

        assert_eq!(
            got,
            vec![
                "RUN_STARTED runId=run threadId=thread",
                "TOOL_CALL_START toolCallId=open toolCallName=lookup",
                "TOOL_CALL_ARGS delta={} toolCallId=open",
                "TOOL_CALL_START toolCallId=dispatched toolCallName=lookup",
                "TOOL_CALL_END toolCallId=dispatched",
                "TOOL_CALL_START toolCallId=retracted toolCallName=lookup",
                "TOOL_CALL_ARGS delta={} toolCallId=retracted",
                "TOOL_CALL_END toolCallId=retracted",
                "TOOL_CALL_RESULT content=(retracted: the call was not executed) messageId=retracted-result role=tool toolCallId=retracted",
                "TOOL_CALL_END toolCallId=open",
                "TOOL_CALL_RESULT content=(no result) messageId=open-result role=tool toolCallId=open",
                "TOOL_CALL_RESULT content=(no result) messageId=dispatched-result role=tool toolCallId=dispatched",
                "RUN_FINISHED runId=run threadId=thread",
            ]
        );
    }

    #[test]
    fn sub_session_events_do_not_end_the_run() {
        // Go TestTranslator_SubSessionEventsDoNotEndTheRun.
        let mut tr = Translator::new("session", "thread", "run");
        let got = translate_all(
            &mut tr,
            vec![
                RtEvent::stream_started("session", "root"),
                RtEvent::agent_switching(true, "root", "child"),
                RtEvent::agent_switching(true, "root", "child"),
                RtEvent::stream_started("sub", "child"),
                RtEvent::agent_choice_reasoning("child", "sub", "thinking", "msg-1"),
                reasoning_reset("child", "sub", "msg-1"),
                RtEvent::error_for_session("sub", "", "child failed"),
                RtEvent::stream_stopped("sub", "child", TURN_END_REASON_ERROR, None),
                // The run ends with the step still open.
                RtEvent::stream_stopped("session", "root", TURN_END_REASON_NORMAL, None),
                RtEvent::agent_switching(false, "child", "root"),
            ],
        );

        assert_eq!(
            got,
            vec![
                "RUN_STARTED runId=run threadId=thread",
                "STEP_STARTED stepName=child",
                "REASONING_START messageId=m1-reasoning",
                "REASONING_MESSAGE_START messageId=m1-reasoning role=reasoning",
                "REASONING_MESSAGE_CONTENT delta=thinking messageId=m1-reasoning",
                "REASONING_MESSAGE_END messageId=m1-reasoning",
                "REASONING_END messageId=m1-reasoning",
                "STEP_FINISHED stepName=child",
                "RUN_FINISHED runId=run threadId=thread",
            ]
        );
    }

    #[test]
    fn terminal_events() {
        // Go TestTranslator_TerminalEvents: a table of runs that end, and the
        // terminal event each produces.
        struct Case {
            events: Vec<RtEvent>,
            end: bool,
            cancel: bool,
            want: Vec<&'static str>,
        }
        let cases: Vec<(&str, Case)> = vec![
            (
                "root error",
                Case {
                    events: vec![
                        RtEvent::agent_choice("root", "session", "partial", "msg-1"),
                        RtEvent::error_for_session("session", "rate_limited", "slow down"),
                        RtEvent::stream_stopped("session", "root", TURN_END_REASON_ERROR, None),
                    ],
                    end: false,
                    cancel: false,
                    want: vec![
                        "RUN_STARTED runId=run threadId=thread",
                        "TEXT_MESSAGE_START messageId=m1 role=assistant",
                        "TEXT_MESSAGE_CONTENT delta=partial messageId=m1",
                        "TEXT_MESSAGE_END messageId=m1",
                        "RUN_ERROR code=rate_limited message=slow down runId=run",
                    ],
                },
            ),
            (
                "error without a stop event",
                Case {
                    events: vec![RtEvent::Error {
                        session_id: String::new(),
                        error: "no model".into(),
                        code: String::new(),
                    }],
                    end: true,
                    cancel: false,
                    want: vec![
                        "RUN_STARTED runId=run threadId=thread",
                        "RUN_ERROR code=run_failed message=no model runId=run",
                    ],
                },
            ),
            (
                "stopped on error without an error event",
                Case {
                    events: vec![RtEvent::stream_stopped(
                        "session",
                        "root",
                        TURN_END_REASON_ERROR,
                        None,
                    )],
                    end: false,
                    cancel: false,
                    want: vec![
                        "RUN_STARTED runId=run threadId=thread",
                        "RUN_ERROR code=run_failed message=run failed runId=run",
                    ],
                },
            ),
            (
                "canceled",
                Case {
                    events: vec![RtEvent::stream_stopped(
                        "session",
                        "root",
                        TURN_END_REASON_CANCELED,
                        None,
                    )],
                    end: false,
                    cancel: false,
                    want: vec![
                        "RUN_STARTED runId=run threadId=thread",
                        "RUN_ERROR code=canceled message=run canceled runId=run",
                    ],
                },
            ),
            (
                "stream closed without a stop event",
                Case {
                    events: vec![RtEvent::agent_choice(
                        "root",
                        "session",
                        "partial",
                        "msg-1",
                    )],
                    end: true,
                    cancel: false,
                    want: vec![
                        "RUN_STARTED runId=run threadId=thread",
                        "TEXT_MESSAGE_START messageId=m1 role=assistant",
                        "TEXT_MESSAGE_CONTENT delta=partial messageId=m1",
                        "TEXT_MESSAGE_END messageId=m1",
                        "RUN_ERROR code=run_failed message=run ended without reporting its outcome runId=run",
                    ],
                },
            ),
            (
                "failed before the first turn",
                Case {
                    events: vec![
                        RtEvent::error_for_session("session", "", "tool setup failed"),
                        RtEvent::stream_stopped("session", "root", "", None),
                    ],
                    end: false,
                    cancel: false,
                    want: vec![
                        "RUN_STARTED runId=run threadId=thread",
                        "RUN_ERROR code=run_failed message=tool setup failed runId=run",
                    ],
                },
            ),
            (
                "no turn ran",
                Case {
                    events: vec![RtEvent::stream_stopped("session", "root", "", None)],
                    end: false,
                    cancel: false,
                    want: vec![
                        "RUN_STARTED runId=run threadId=thread",
                        "RUN_FINISHED runId=run threadId=thread",
                    ],
                },
            ),
            (
                "iteration limit",
                Case {
                    events: vec![
                        partial("call-1", "lookup", "{}"),
                        RtEvent::stream_stopped(
                            "session",
                            "root",
                            STREAM_STOP_REASON_MAX_ITERATIONS,
                            None,
                        ),
                    ],
                    end: false,
                    cancel: false,
                    want: vec![
                        "RUN_STARTED runId=run threadId=thread",
                        "TOOL_CALL_START toolCallId=call-1 toolCallName=lookup",
                        "TOOL_CALL_ARGS delta={} toolCallId=call-1",
                        "TOOL_CALL_END toolCallId=call-1",
                        "RUN_ERROR code=max_iterations message=run stopped: max_iterations runId=run",
                    ],
                },
            ),
            (
                "token limit",
                Case {
                    events: vec![
                        RtEvent::agent_choice("root", "session", "partial", "msg-1"),
                        stopped_with_finish(TURN_END_REASON_NORMAL, FinishReason::Length),
                    ],
                    end: false,
                    cancel: false,
                    want: vec![
                        "RUN_STARTED runId=run threadId=thread",
                        "TEXT_MESSAGE_START messageId=m1 role=assistant",
                        "TEXT_MESSAGE_CONTENT delta=partial messageId=m1",
                        "TEXT_MESSAGE_END messageId=m1",
                        "RUN_ERROR code=length message=the model reached its output token limit: the answer is incomplete runId=run",
                    ],
                },
            ),
            (
                "refusal",
                Case {
                    events: vec![stopped_with_finish(
                        TURN_END_REASON_NORMAL,
                        FinishReason::Refusal,
                    )],
                    end: false,
                    cancel: false,
                    want: vec![
                        "RUN_STARTED runId=run threadId=thread",
                        "RUN_ERROR code=refusal message=the model refused to answer runId=run",
                    ],
                },
            ),
            (
                "budget exceeded",
                Case {
                    events: vec![RtEvent::stream_stopped(
                        "session",
                        "root",
                        "budget_exceeded",
                        None,
                    )],
                    end: false,
                    cancel: false,
                    want: vec![
                        "RUN_STARTED runId=run threadId=thread",
                        "RUN_ERROR code=budget_exceeded message=run stopped: budget_exceeded runId=run",
                    ],
                },
            ),
            (
                "hook blocked",
                Case {
                    events: vec![
                        RtEvent::error_for_session(
                            "session",
                            ERROR_CODE_HOOK_BLOCKED,
                            "denied by policy",
                        ),
                        RtEvent::stream_stopped("session", "root", "hook_blocked", None),
                    ],
                    end: false,
                    cancel: false,
                    want: vec![
                        "RUN_STARTED runId=run threadId=thread",
                        "RUN_ERROR code=hook_blocked message=denied by policy runId=run",
                    ],
                },
            ),
            (
                "stream closed by a cancellation",
                Case {
                    events: vec![],
                    end: true,
                    cancel: true,
                    want: vec![
                        "RUN_STARTED runId=run threadId=thread",
                        "RUN_ERROR code=canceled message=run canceled runId=run",
                    ],
                },
            ),
        ];

        for (name, tc) in cases {
            let mut tr = Translator::new("session", "thread", "run");
            let mut got: Vec<String> = translate_all(&mut tr, tc.events.clone());
            if tc.end {
                assert!(!tr.terminated(), "{name}: the run ended before end()");
                got.extend(
                    tr.end(tc.cancel)
                        .iter()
                        .flat_map(|e| render(std::slice::from_ref(e))),
                );
            }
            assert_eq!(got, tc.want, "{name}");
            assert!(tr.terminated(), "{name}: the run did not terminate");
            assert!(
                tr.end(false).is_empty(),
                "{name}: a second end() streamed events"
            );
        }
    }

    #[test]
    fn custom_events() {
        // Go TestTranslator_CustomEvents. The SDK's CustomEvent.Validate and
        // the value identity check have no Rust counterpart (the value is a
        // serialized copy); the names and the wire discriminators carry it.
        let mut tr = Translator::new("session", "thread", "run");
        let mut names: Vec<String> = Vec::new();
        for event in [
            RtEvent::warning("careful", "root"),
            session_title(),
            RtEvent::model_fallback("root", "a", "b", "overloaded", 1, 3),
        ] {
            for out in tr.translate(event) {
                if let Event::Custom(custom) = &out {
                    assert_eq!(custom.kind, EVENT_TYPE_CUSTOM);
                    assert!(!custom.value.is_null());
                    names.push(custom.name.clone());
                }
            }
        }
        assert_eq!(
            names,
            vec![
                "docker-agent.warning",
                "docker-agent.session_title",
                "docker-agent.model_fallback",
            ]
        );
    }

    // A failed compaction reports an error and the run goes on.
    #[test]
    fn error_does_not_end_the_run() {
        // Go TestTranslator_ErrorDoesNotEndTheRun.
        let mut tr = Translator::new("session", "thread", "run");
        let compaction = RtEvent::error_for_session("session", "", "compaction failed");
        let mut out = Vec::new();
        for event in [
            RtEvent::stream_started("session", "root"),
            compaction,
            RtEvent::agent_choice("root", "session", "answer", "msg-1"),
            RtEvent::stream_stopped("session", "root", TURN_END_REASON_NORMAL, None),
        ] {
            out.extend(tr.translate(event));
        }

        let kinds: Vec<&str> = out.iter().map(|e| e.kind()).collect();
        assert_eq!(
            kinds,
            vec![
                EVENT_TYPE_RUN_STARTED,
                EVENT_TYPE_TEXT_MESSAGE_START,
                EVENT_TYPE_TEXT_MESSAGE_CONTENT,
                EVENT_TYPE_TEXT_MESSAGE_END,
                EVENT_TYPE_CUSTOM,
                EVENT_TYPE_RUN_FINISHED,
            ]
        );
        let Event::Custom(custom) = &out[4] else {
            panic!("the fifth event is CUSTOM");
        };
        assert_eq!(custom.name, "docker-agent.error");
    }

    // The SDK encoder rejects a tool call without a name, which would end the
    // stream. The Rust wire types carry the name as a plain string, so the
    // check is that an unnamed call is announced as "tool".
    #[test]
    fn unnamed_tool_call_is_valid() {
        // Go TestTranslator_UnnamedToolCallIsValid.
        let mut tr = Translator::new("session", "thread", "run");
        for event in [
            RtEvent::tool_call(
                ToolCall {
                    id: "whole".into(),
                    ..ToolCall::default()
                },
                Tool::default(),
                "root",
            ),
            partial("streamed", "", "{}"),
            RtEvent::tool_call_response("orphan", Tool::default(), None, "ok", "root"),
        ] {
            for out in tr.translate(event) {
                let json = serde_json::to_value(&out).expect("events serialize");
                assert!(!json["type"].as_str().unwrap_or("").is_empty());
                if out.kind() == EVENT_TYPE_TOOL_CALL_START {
                    assert_eq!(json["toolCallName"].as_str().unwrap(), "tool");
                }
            }
        }
    }

    // An interrupt ends everything the run started but leaves the paused call
    // without a result; the resumed run sends only that result.
    #[test]
    fn interrupt_and_resume() {
        // Go TestTranslator_InterruptAndResume.
        let call = ToolCall::function("call-1", "lookup", "{\"city\":\"Paris\"}");
        let mut tr = Translator::new("session", "thread", "run-1");
        let mut out = Vec::new();
        for event in [
            RtEvent::stream_started("session", "root"),
            RtEvent::agent_switching(true, "root", "helper"),
            RtEvent::agent_choice("helper", "session", "Let me check", "msg-1"),
            RtEvent::tool_call_confirmation(call.clone(), tool("lookup"), "helper"),
        ] {
            out.extend(tr.translate(event));
        }
        let paused = tr.paused();
        assert_eq!(paused.pending.len(), 1);
        assert_eq!(paused.pending[0].id, "call-1");
        out.extend(tr.interrupt(vec![Interrupt {
            id: "interrupt-1".into(),
            reason: "tool_call".into(),
            tool_call_id: "call-1".into(),
            ..Interrupt::default()
        }]));
        assert!(tr
            .translate(RtEvent::agent_choice("helper", "session", "late", "msg-2"))
            .is_empty());

        let kinds: Vec<&str> = out.iter().map(|e| e.kind()).collect();
        assert_eq!(
            kinds,
            vec![
                EVENT_TYPE_RUN_STARTED,
                EVENT_TYPE_STEP_STARTED,
                EVENT_TYPE_TEXT_MESSAGE_START,
                EVENT_TYPE_TEXT_MESSAGE_CONTENT,
                EVENT_TYPE_TEXT_MESSAGE_END,
                EVENT_TYPE_TOOL_CALL_START,
                EVENT_TYPE_TOOL_CALL_ARGS,
                EVENT_TYPE_TOOL_CALL_END,
                EVENT_TYPE_STEP_FINISHED,
                EVENT_TYPE_RUN_FINISHED,
            ]
        );
        let Event::RunFinished(finished) = out.last().expect("RUN_FINISHED last") else {
            panic!("the run ends with RUN_FINISHED");
        };
        let outcome = finished.outcome.as_ref().expect("the interrupt outcome");
        assert_eq!(outcome.kind, RUN_FINISHED_OUTCOME_INTERRUPT);

        let mut resumed = Translator::new_resume("session", "thread", "run-2", paused, "call-1");
        let got = translate_all(
            &mut resumed,
            vec![
                RtEvent::tool_call(call, tool("lookup"), "helper"),
                RtEvent::tool_call_response("call-1", tool("lookup"), None, "sunny", "helper"),
                RtEvent::stream_stopped("session", "root", TURN_END_REASON_NORMAL, None),
            ],
        );
        assert_eq!(
            got,
            vec![
                "RUN_STARTED runId=run-2 threadId=thread",
                "TOOL_CALL_RESULT content=sunny messageId=call-1-result role=tool toolCallId=call-1",
                "RUN_FINISHED runId=run-2 threadId=thread",
            ]
        );
    }

    // A resumed run keeps the wire IDs of the paused one: a reused call ID
    // never names two calls the client has seen.
    #[test]
    fn resume_keeps_wire_ids() {
        // Go TestTranslator_ResumeKeepsWireIDs.
        let call = ToolCall::function("call_0", "lookup", "{}");
        let mut tr = Translator::new("session", "thread", "run-1");
        translate_all(
            &mut tr,
            vec![
                RtEvent::tool_call(call.clone(), Tool::default(), "root"),
                RtEvent::tool_call_response("call_0", tool("lookup"), None, "first", "root"),
                RtEvent::tool_call_confirmation(call, tool("lookup"), "root"),
            ],
        );
        assert_eq!(tr.wire_id("root", "call_0"), "call_0-2");

        let mut resumed =
            Translator::new_resume("session", "thread", "run-2", tr.paused(), "call_0-2");
        let got = translate_all(
            &mut resumed,
            vec![
                RtEvent::tool_call(
                    ToolCall::function("call_0", "lookup", "{}"),
                    tool("lookup"),
                    "root",
                ),
                RtEvent::tool_call_response("call_0", tool("lookup"), None, "second", "root"),
                // Go reuses the same call (`Arguments: "{}"`), so the third
                // call emits its ARGS delta too.
                RtEvent::tool_call(
                    ToolCall::function("call_0", "lookup", "{}"),
                    Tool::default(),
                    "root",
                ),
                RtEvent::tool_call_response("call_0", tool("lookup"), None, "third", "root"),
                RtEvent::stream_stopped("session", "root", TURN_END_REASON_NORMAL, None),
            ],
        );
        assert_eq!(
            got,
            vec![
                "RUN_STARTED runId=run-2 threadId=thread",
                "TOOL_CALL_RESULT content=second messageId=call_0-2-result role=tool toolCallId=call_0-2",
                "TOOL_CALL_START toolCallId=call_0-3 toolCallName=lookup",
                "TOOL_CALL_ARGS delta={} toolCallId=call_0-3",
                "TOOL_CALL_END toolCallId=call_0-3",
                "TOOL_CALL_RESULT content=third messageId=call_0-3-result role=tool toolCallId=call_0-3",
                "RUN_FINISHED runId=run-2 threadId=thread",
            ]
        );
    }

    // A parked run drained on expiry: a pending call that ran keeps its result
    // for the run that abandons the interrupt; one that never ran is canceled.
    //
    // Go drives this through `parkedRun.cancelAndDrain()` (server.rs); this
    // port drains the same events through [`PausedCalls::record`] directly.
    #[test]
    fn abandon_keeps_results_of_calls_that_ran() {
        // Go TestTranslator_AbandonKeepsResultsOfCallsThatRan.
        let lookup = tool("lookup");
        let mut paused = PausedCalls {
            pending: vec![
                Invocation {
                    key: ToolCallKey {
                        agent: "root".into(),
                        id: "call-1".into(),
                    },
                    id: "call-1".into(),
                    state: ToolCallState::Ended,
                    ..Invocation::default()
                },
                Invocation {
                    key: ToolCallKey {
                        agent: "root".into(),
                        id: "call-2".into(),
                    },
                    id: "call-2".into(),
                    state: ToolCallState::Ended,
                    ..Invocation::default()
                },
            ],
            wire_ids: Vec::new(),
        };
        for event in [
            RtEvent::tool_call(
                ToolCall::function("call-2", "lookup", ""),
                lookup.clone(),
                "root",
            ),
            RtEvent::tool_call_response("call-2", lookup.clone(), None, "sunny", "root"),
            RtEvent::tool_call_response("call-1", lookup, None, "canceled", "root"),
        ] {
            paused.record(&event);
        }

        let mut tr = Translator::new_abandon("session", "thread", "run-2", paused);
        let mut out = tr.start(Vec::new());
        out.extend(tr.finish());
        let mut results: Vec<String> = Vec::new();
        for ev in &out {
            if let Event::ToolCallResult(r) = ev {
                results.push(format!("{}={}", r.tool_call_id, r.content));
            }
        }
        assert_eq!(
            results,
            vec![
                format!("call-1={ABANDONED_TOOL_RESULT}"),
                "call-2=sunny".to_string(),
            ]
        );
    }

    // Go TestTranslator_UsageOnTerminalEvents (conformance_test.go), the
    // terminal-events half: every terminal event carries the run's summed
    // usage, and a run with no response sends no `usage` key at all.
    #[test]
    fn usage_on_terminal_events() {
        use ruagent_core::chat::Usage as ChatUsage;
        use ruagent_runtime::runtime::event::{AgentContext, MessageUsage, Usage as SnapshotUsage};
        use ruagent_runtime::session::Evaluation;
        use serde_json::json;

        // Go's conformance helper: the snapshot figures (999) must never be
        // counted, only the last message's.
        let usage_message = |model: &str, u: ChatUsage| {
            RtEvent::token_usage(
                "session",
                "root",
                SnapshotUsage {
                    input_tokens: 999,
                    output_tokens: 999,
                    last_message: Some(MessageUsage {
                        usage: u,
                        model: model.to_string(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
        };
        let reported = [
            RtEvent::stream_started("session", "root"),
            usage_message(
                "OpenAI/gpt-5",
                ChatUsage {
                    input_tokens: 10,
                    output_tokens: 5,
                    cached_input_tokens: 80,
                    cache_write_tokens: 4,
                    reasoning_tokens: 2,
                    ..Default::default()
                },
            ),
            usage_message(
                "anthropic/claude-sonnet-4-5",
                ChatUsage {
                    input_tokens: 7,
                    output_tokens: 3,
                    ..Default::default()
                },
            ),
            // A sub-agent's response, on its own session.
            RtEvent::token_usage(
                "child",
                "helper",
                SnapshotUsage {
                    last_message: Some(MessageUsage {
                        usage: ChatUsage {
                            input_tokens: 1,
                            output_tokens: 1,
                            cached_input_tokens: 2,
                            ..Default::default()
                        },
                        model: "openai/gpt-5".into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            ),
            // A snapshot refresh: not a response.
            RtEvent::token_usage(
                "session",
                "root",
                SnapshotUsage {
                    snapshot_only: true,
                    last_message: Some(MessageUsage {
                        usage: ChatUsage {
                            input_tokens: 1000,
                            ..Default::default()
                        },
                        model: "openai/gpt-5".into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            ),
            // A snapshot without a response at all.
            RtEvent::token_usage(
                "session",
                "root",
                SnapshotUsage {
                    input_tokens: 1000,
                    ..Default::default()
                },
            ),
            // A hook evaluator's call, under the bare name evaluators report,
            // then one that reported no usage.
            RtEvent::EvaluationUsage {
                ctx: AgentContext::new("root"),
                session_id: "session".into(),
                evaluation: Evaluation {
                    model: "gpt-5-mini".into(),
                    usage: Some(ChatUsage {
                        input_tokens: 30,
                        output_tokens: 2,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            },
            RtEvent::EvaluationUsage {
                ctx: AgentContext::new("root"),
                session_id: "session".into(),
                evaluation: Evaluation {
                    model: "gpt-5-nano".into(),
                    ..Default::default()
                },
            },
        ];
        let want = json!([
            {"provider":"openai","model":"gpt-5","inputTokens":97,"outputTokens":6,"totalTokens":103,"cachedInputTokens":82,"cacheWriteInputTokens":4,"reasoningTokens":2},
            {"provider":"anthropic","model":"claude-sonnet-4-5","inputTokens":7,"outputTokens":3,"totalTokens":10},
            {"model":"gpt-5-mini","inputTokens":30,"outputTokens":2,"totalTokens":32},
        ]);

        let usage_of = |ends: fn(&mut Translator) -> Vec<Event>| -> Vec<Event> {
            let mut tr = Translator::new("session", "thread", "run");
            let mut out = Vec::new();
            for event in reported.iter().cloned() {
                out.extend(tr.translate(event));
            }
            out.extend(ends(&mut tr));
            out
        };

        // A normal stop ends the run with RUN_FINISHED carrying the usage.
        let out = usage_of(|tr| {
            tr.translate(RtEvent::stream_stopped(
                "session",
                "root",
                TURN_END_REASON_NORMAL,
                None,
            ))
        });
        let Event::RunFinished(finished) = out.last().expect("RUN_FINISHED last") else {
            panic!("the run ends with RUN_FINISHED");
        };
        assert_eq!(serde_json::to_value(&finished.usage).unwrap(), want);

        // A failure ends the run with RUN_ERROR carrying the usage.
        let out = usage_of(|tr| tr.fail("boom", ERROR_CODE_FAILED));
        let Event::RunError(err) = out.last().expect("RUN_ERROR last") else {
            panic!("the run ends with RUN_ERROR");
        };
        assert_eq!(serde_json::to_value(&err.usage).unwrap(), want);

        // A cancellation ends the run with RUN_ERROR carrying the usage.
        let out = usage_of(|tr| tr.end(true));
        let Event::RunError(err) = out.last().expect("RUN_ERROR last") else {
            panic!("the run ends with RUN_ERROR");
        };
        assert_eq!(serde_json::to_value(&err.usage).unwrap(), want);

        // No response: no usage.
        let mut tr = Translator::new("session", "thread", "run");
        let out = tr.translate(RtEvent::stream_stopped(
            "session",
            "root",
            TURN_END_REASON_NORMAL,
            None,
        ));
        let Event::RunFinished(finished) = out.last().expect("RUN_FINISHED last") else {
            panic!("the run ends with RUN_FINISHED");
        };
        let data = serde_json::to_value(finished).unwrap();
        assert!(
            data.get("usage").is_none(),
            "no response sends no usage: {data}"
        );
    }
}
