//! Port of docker-agent `pkg/runtime/toolexec/dispatcher.go` (+ `approval.go`,
//! `tool_hooks.go`).
//!
//! Ported: batch processing (client calls first, concurrent calls, batch
//! cancellation), unknown-tool / missing-handler errors, the
//! tool_input_transform / tool_guard / preempt-yolo lanes, the approval
//! pipeline (permission rules + safety mode, the embedder's [`Approval`],
//! pre_tool_use / permission_request hooks with rewritten-input rechecks,
//! legacy read-only fast path, the user confirmation over the resume
//! channel), resume verdicts, tool invocation with tool_response_transform,
//! error translation, result recording, post_tool_use, out-of-band runs
//! ([`Dispatcher::run_out_of_band`]) and the confirmation gate (see
//! [`super::confirm`]).
//!
//! Deferred (need crates not yet wired): run journal (durable runtime),
//! todo ordering (`holdTodoOrder`), the `AppendThought` / `Recall` /
//! `UpdateTodoList` runtime capabilities (no stores wired), OpenTelemetry
//! spans.

use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;
use futures::future::join_all;
use ruagent_core::chat::{
    Base64BoundedError, Document, DocumentSource, ImageUrlDetail, MAX_INLINE_BINARY_SIZE,
    Message as ChatMessage, MessageImageUrl, MessagePart, MessagePartType, MessageRole,
    decode_base64_bounded, detect_mime_type_by_content,
};
use ruagent_core::tools::todo::{ConversationLists, List, ListUpdate};
use ruagent_core::tools::{
    Capability, DocumentContent, ScratchpadAppender, Tool, ToolCall, ToolCallResult, ToolRuntime,
};
use ruagent_core::{Context, Error, Result};
use ruagent_hooks::builtins::bound_tool_result;
use ruagent_support::safety::{self, Label};
use ruagent_tools::permissions::{
    Checker as RulesChecker, Decision as RulesDecision, command_allow_covers_call,
};
use serde_json::{Map, Value};
use tokio::sync::{Mutex, mpsc};

use super::confirm::{Gate, StopRunError, stop_run_from};
use super::permissions::*;
use crate::agent::Agent;
use crate::runtime::event::{AgentContext, Event};
use crate::runtime::hooks::{self, Decision, HookDispatcher};
use crate::runtime::resume::{ResumeRequest, ResumeType};
use crate::session::{self, SafetyPolicy, SharedSession};

/// Go `InterruptedResult`.
pub const INTERRUPTED_RESULT: &str =
    "The tool call was interrupted before it returned a result; it may or may not have run.";

/// Go `CallOutcome`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallOutcome {
    pub canceled: bool,
    pub stop_run: bool,
    pub stop_message: String,
}

/// Go `Emitter` (implemented by the runtime's `sinkEmitter`).
#[async_trait]
pub trait Emitter: Send + Sync {
    fn emit(&self, e: Event);
    /// Go `EmitToolCall`.
    fn emit_tool_call(&self, tc: ToolCall, tool: Tool, agent: &str) {
        self.emit(Event::tool_call(tc, tool, agent));
    }
    /// Go `EmitToolCallOutput`: a streamed chunk of a tool's output.
    fn emit_tool_call_output(&self, tool_call_id: &str, tool: Tool, output: &str, agent: &str) {
        self.emit(Event::ToolCallOutput {
            ctx: super::super::event::AgentContext::new(agent),
            tool_call_id: tool_call_id.into(),
            tool_definition: tool,
            output: output.into(),
        });
    }
    /// Go `EmitToolCallResponse`.
    fn emit_tool_call_response(
        &self,
        tool_call_id: &str,
        tool: Tool,
        result: Option<ToolCallResult>,
        output: &str,
        agent: &str,
    ) {
        self.emit(Event::tool_call_response(
            tool_call_id,
            tool,
            result,
            output,
            agent,
        ));
    }
    /// Go `EmitToolCallConfirmation`.
    fn emit_tool_call_confirmation(
        &self,
        tc: ToolCall,
        tool: Tool,
        agent: &str,
        metadata: std::collections::BTreeMap<String, String>,
    ) {
        let mut e = Event::tool_call_confirmation(tc, tool, agent);
        if let Event::ToolCallConfirmation { metadata: m, .. } = &mut e {
            *m = metadata;
        }
        self.emit(e);
    }
    /// Go `EmitHookBlocked`.
    fn emit_hook_blocked(&self, tc: ToolCall, tool: Tool, message: &str, agent: &str) {
        self.emit(Event::hook_blocked(tc, tool, message, agent));
    }
    /// Records `msg` in the session, persists it and emits MessageAdded.
    async fn add_message(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        msg: session::Message,
        agent: &str,
    );
}

/// Go `toolexec.ToolHandler`: a runtime-managed tool (transfer_task, …).
#[async_trait]
pub trait RuntimeToolHandler: Send + Sync {
    async fn call(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        tc: &ToolCall,
        rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult>;
}

/// Go `ApprovalRequest`.
pub struct ApprovalRequest<'a> {
    pub session: &'a SharedSession,
    pub tool: &'a Tool,
    pub call: &'a ToolCall,
    pub decision: PermissionDecision,
}

/// Go `toolexec.Approval`: the embedder's addition to tool approval.
#[async_trait]
pub trait Approval: Send + Sync {
    async fn decide(&self, _ctx: &Context, req: ApprovalRequest<'_>) -> PermissionDecision {
        req.decision
    }
    /// `Some` answers a call the user would be asked about.
    async fn answer(
        &self,
        _ctx: &Context,
        _req: ApprovalRequest<'_>,
    ) -> Option<PermissionDecision> {
        None
    }
}

/// Go `resumeChan` (one queued decision) + `confirmationMu`: only one
/// confirmation can be waiting at a time because ResumeRequest has no
/// tool-call ID. The internal receiver mutex is the confirmation mutex:
/// [`Dispatcher::process`] and the confirmation gate share the channel, so
/// prompts serialise the same way Go serialises them with `confirmationMu`.
pub struct ResumeChannel {
    tx: mpsc::Sender<ResumeRequest>,
    rx: Mutex<mpsc::Receiver<ResumeRequest>>,
}

impl Default for ResumeChannel {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel(1);
        Self {
            tx,
            rx: Mutex::new(rx),
        }
    }
}

impl ResumeChannel {
    /// Non-blocking, like Go: dropped when nobody can take it.
    pub fn send(&self, req: ResumeRequest) -> bool {
        self.tx.try_send(req).is_ok()
    }

    /// Go `armResume`: drops a stale queued decision. Callers that already
    /// hold the receiver lock drain the guard they hold instead (see
    /// [`Dispatcher::prepare_confirmation`]).
    pub fn arm(&self) {
        if let Ok(mut rx) = self.rx.try_lock() {
            while rx.try_recv().is_ok() {}
        }
    }

    /// Test constructor for Go's `make(chan ResumeRequest, n)` buffers: the
    /// runtime always builds the capacity-1 channel.
    #[cfg(test)]
    pub(crate) fn buffered(capacity: usize) -> Self {
        let (tx, rx) = mpsc::channel(capacity);
        Self {
            tx,
            rx: Mutex::new(rx),
        }
    }

    /// Test seam for Go's `g.Mu.Lock()` / `d.Mu.Lock()`: holds the
    /// confirmation mutex so a call queues behind it.
    #[cfg(test)]
    pub(crate) fn hold_confirmation_lock(
        &self,
    ) -> Option<tokio::sync::MutexGuard<'_, mpsc::Receiver<ResumeRequest>>> {
        self.rx.try_lock().ok()
    }

    pub(crate) async fn lock(&self) -> tokio::sync::MutexGuard<'_, mpsc::Receiver<ResumeRequest>> {
        self.rx.lock().await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BatchCause {
    CanceledByUser,
    StoppedByHook,
}

/// Go `Dispatcher`. Built per batch by the runtime.
pub struct Dispatcher {
    pub agent: Arc<Agent>,
    pub emitter: Arc<dyn Emitter>,
    pub hooks: Option<Arc<dyn HookDispatcher>>,
    /// Team-tier checkers; the session tier is built from the session.
    pub permissions: Vec<NamedChecker>,
    pub approval: Option<Arc<dyn Approval>>,
    pub handlers: HashMap<String, Arc<dyn RuntimeToolHandler>>,
    pub resume: Arc<ResumeChannel>,
    /// Go `PrepareConfirmation`: runs under the confirmation lock right
    /// before a prompt (the runtime's `armResume` discards an earlier
    /// decision). May be nil — then a decision queued before the prompt
    /// answers it. The locked receiver is handed over because the lock is
    /// held while it runs.
    pub prepare_confirmation: Option<PrepareConfirmation>,
    /// Go `TodoLists`: binds the todo lists of this batch's conversation to
    /// its tool calls; `None` leaves todo tools on their own storage.
    pub todo_lists: Option<Arc<dyn ConversationLists>>,
    /// Go `todoOrder`: keeps todo results in the order their lists changed.
    pub todo_order: TodoOrder,
    /// Go `AppendThought`: the conversation's think scratchpads; `None`
    /// makes the think tool report them unavailable.
    pub append_thought: Option<Arc<dyn ScratchpadAppender>>,
    /// Go `Recall`: delivers a tool-produced recall (scheduler, background
    /// jobs) back into the conversation; `None` = unsupported.
    pub recall: Option<RecallFn>,
}

/// Go `Dispatcher.Recall`.
pub type RecallFn = Arc<dyn Fn(&Context, &str) -> Result<()> + Send + Sync>;

/// Go `Dispatcher.todoOrder`: while a call holds it, the batch's other calls
/// stay off the todo lists until that call's result is recorded.
#[derive(Clone, Default)]
pub struct TodoOrder(Arc<Mutex<()>>);

/// One call's hold on [`TodoOrder`] (Go `todoOrderHeld`/`todoOrderDone`).
#[derive(Default)]
pub(crate) struct TodoHold {
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
    done: bool,
}

/// Go `PrepareConfirmation`: the runtime wires `armResume` (drop stale
/// decisions) as this callback; the locked resume receiver is passed in.
pub type PrepareConfirmation = Arc<dyn Fn(&mut mpsc::Receiver<ResumeRequest>) + Send + Sync>;

/// Go `deferredToClient`.
/// Go `splitClientCalls`: client-executed calls are deferred first, so the
/// client sees them while server calls still run.
fn split_client_calls<'a>(
    calls: &'a [ToolCall],
    by_name: &HashMap<&str, &Tool>,
) -> (Vec<&'a ToolCall>, Vec<&'a ToolCall>) {
    calls.iter().partition(|tc| {
        by_name
            .get(tc.function.name.as_str())
            .is_some_and(|t| deferred_to_client(t))
    })
}

pub fn deferred_to_client(t: &Tool) -> bool {
    t.client_executed && t.handler.is_none()
}

impl Dispatcher {
    /// Go `Process`. Returns `(stop_run, stop_message)`; cancellation halts
    /// the batch but not the loop.
    pub async fn process(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        calls: &[ToolCall],
        agent_tools: &[Tool],
    ) -> (bool, String) {
        let by_name: HashMap<&str, &Tool> =
            agent_tools.iter().map(|t| (t.name.as_str(), t)).collect();
        let batch = ctx.child();
        let cause = StdMutex::new(None);

        let run = |tc: &ToolCall| {
            let batch = &batch;
            let cause = &cause;
            let by_name = &by_name;
            let tc = tc.clone();
            async move {
                let mut c = self.new_call(sess, tc, by_name, cause);
                let out = c.run(batch).await;
                c.release_todo_order();
                let set = if out.canceled {
                    Some(BatchCause::CanceledByUser)
                } else if out.stop_run {
                    Some(BatchCause::StoppedByHook)
                } else {
                    None
                };
                if let Some(s) = set {
                    let mut g = cause.lock().unwrap();
                    if g.is_none() {
                        *g = Some(s);
                        batch.cancel.cancel();
                    }
                }
                out
            }
        };
        let (client, server) = split_client_calls(calls, &by_name);
        let mut outcomes = join_all(client.into_iter().map(&run)).await;
        outcomes.extend(join_all(server.into_iter().map(&run)).await);
        outcomes
            .into_iter()
            .find(|o| o.stop_run)
            .map_or((false, String::new()), |o| (true, o.stop_message))
    }

    /// Go `newCall`: a call to a tool the agent lacks keeps a name-only
    /// stand-in and reports itself unavailable.
    fn new_call<'a>(
        &'a self,
        sess: &'a SharedSession,
        tc: ToolCall,
        by_name: &HashMap<&str, &Tool>,
        cause: &'a StdMutex<Option<BatchCause>>,
    ) -> Call<'a> {
        let (tool, available) = match by_name.get(tc.function.name.as_str()) {
            Some(t) => ((*t).clone(), true),
            None => (
                Tool {
                    name: tc.function.name.clone(),
                    ..Default::default()
                },
                false,
            ),
        };
        Call::new(self, sess, tc, tool, available, false, cause)
    }

    /// Go `RunOutOfBand`: the same approval and hook pipeline as a model
    /// call, without writing an unmatched tool response into the
    /// conversation.
    pub async fn run_out_of_band(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        tc: ToolCall,
        tool: Tool,
    ) -> Result<ToolCallResult> {
        let cause = StdMutex::new(None);
        let slot = StdMutex::new(None);
        let mut c = Call::new(self, sess, tc, tool, true, true, &cause);
        let outcome = c.approve_and_run(ctx, Approved::Capture(&slot)).await;
        if ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if outcome.stop_run {
            return Err(Error::Other(anyhow::anyhow!("tool call stopped by hook")));
        }
        let result = slot.into_inner().unwrap_or_else(|e| e.into_inner());
        result.ok_or(Error::ConfirmationDenied)
    }
}

/// Go's `runTool` closure, made explicit: what the approval pipeline does
/// once it approves.
pub(crate) enum Approved<'a> {
    /// Batch path: run the chosen executor.
    Exec(&'a Exec),
    /// Go `RunOutOfBand`: run the toolset, capture the result. A mutex slot
    /// because the action travels as `&Approved` and the slot must stay
    /// writable through the shared borrow.
    Capture(&'a StdMutex<Option<ToolCallResult>>),
    /// Go `Gate`: mark approved; the caller runs the action itself.
    Mark,
}

pub(crate) struct Call<'a> {
    pub(crate) d: &'a Dispatcher,
    pub(crate) sess: &'a SharedSession,
    /// Mutable: pre_tool_use hooks may rewrite arguments.
    pub(crate) tc: ToolCall,
    /// `tool.Name` is always set; other fields zero when `!available`.
    pub(crate) tool: Tool,
    /// False when the tool wasn't in the agent's toolset.
    pub(crate) available: bool,
    /// True for nested actions not recorded in the model conversation.
    pub(crate) out_of_band: bool,
    /// Whether an out-of-band ToolCall event was emitted.
    pub(crate) started: bool,
    /// Whether an out-of-band confirmation was emitted.
    pub(crate) prompted: bool,
    /// Whether events, approval hooks and response transforms see the call
    /// without its arguments.
    pub(crate) hide_input: bool,
    /// Latest synthesized error response.
    pub(crate) last_error: String,
    /// Whether the approval pipeline reached an approval.
    pub(crate) approved: bool,

    /// pre_tool_use preempt-yolo lane result cache. The first
    /// consult re-dispatches and stores the verdict; later calls return the
    /// cached result. askUser and confirmationMetadata read it directly;
    /// recheck_rewritten_input resets the cache on purpose.
    pre_yolo_computed: bool,
    pre_yolo_result: Option<hooks::HookResult>,

    guard_computed: bool,
    guard_result: Option<hooks::HookResult>,
    /// A new ask after a legacy rewrite cannot be bypassed by earlier grants.
    rewritten_input_ask: bool,

    /// Safety-label cache: the classifier result is stable for the call, and
    /// permission_decision + confirmation_metadata + notify_approval all
    /// consume it. None until computed; a rewrite resets it.
    label: Option<Label>,

    /// Go `todoOrderMu` + its state.
    todo_hold: StdMutex<TodoHold>,

    pub(crate) cause: &'a StdMutex<Option<BatchCause>>,

    /// Go `ranAs`: the call as its tool was given it, when a call cut off
    /// mid-run is run again.
    ran_as: Option<ToolCall>,
    /// Go `hookFollows`: a post_tool_use hook follows the recorded result.
    hook_follows: std::sync::atomic::AtomicBool,
    /// Go `record`: results the journal notes with the call's outcome.
    deferred: StdMutex<Vec<ChatMessage>>,
    /// Go `journalErr`: the first time the journal lost track of the call.
    journal_err: StdMutex<Option<String>>,
}

/// Go `sameInvocation`: whether two calls give a tool the same thing to
/// do. Arguments compare as written: no reading of two texts as one value
/// is safe here (numbers lose digits).
fn same_invocation(a: &ToolCall, b: &ToolCall) -> bool {
    a.function.name == b.function.name && a.function.arguments == b.function.arguments
}

/// Go `replaySafe`: running the tool again with the same arguments is
/// harmless, as its idempotent annotation says. A delegating tool never is:
/// what the other agent did is not on record.
fn replay_safe(tool: &Tool) -> bool {
    tool.annotations.idempotent_hint == Some(true) && !tool.delegation
}

/// Go `Dispatcher.Journal`: the run's call journal, when the run is durable.
fn journal(ctx: &Context) -> Option<Arc<crate::runtime::durable::RunRecord>> {
    crate::runtime::durable::run_record_from(ctx)
}

fn to_journal_outcome(o: &CallOutcome) -> crate::runtime::durable::CallOutcome {
    crate::runtime::durable::CallOutcome {
        canceled: o.canceled,
        stop_run: o.stop_run,
        stop_message: o.stop_message.clone(),
    }
}

pub(crate) enum Exec {
    Client,
    Runtime(Arc<dyn RuntimeToolHandler>),
    Toolset,
}

impl<'a> Call<'a> {
    pub(crate) fn new(
        d: &'a Dispatcher,
        sess: &'a SharedSession,
        tc: ToolCall,
        tool: Tool,
        available: bool,
        out_of_band: bool,
        cause: &'a StdMutex<Option<BatchCause>>,
    ) -> Self {
        Self {
            d,
            sess,
            tc,
            tool,
            available,
            out_of_band,
            started: false,
            prompted: false,
            hide_input: false,
            last_error: String::new(),
            approved: false,
            pre_yolo_computed: false,
            pre_yolo_result: None,
            guard_computed: false,
            guard_result: None,
            rewritten_input_ask: false,
            label: None,
            todo_hold: StdMutex::new(TodoHold::default()),
            cause,
            ran_as: None,
            hook_follows: std::sync::atomic::AtomicBool::new(false),
            deferred: StdMutex::new(Vec::new()),
            journal_err: StdMutex::new(None),
        }
    }

    /// Go `note`: remembers the first time the journal could not keep
    /// track of the call.
    fn note(&self, r: Result<()>) {
        if let Err(e) = r {
            self.journal_err
                .lock()
                .unwrap()
                .get_or_insert_with(|| e.to_string());
        }
    }

    /// Go `call.run`: [`Call::process`] under the run's call journal. A call
    /// the journal saw finish keeps its outcome; one whose result is
    /// recorded only gets its post_tool_use hook; one cut off mid-run runs
    /// again only when that is safe, as it was given then.
    pub(crate) async fn run(&mut self, ctx: &Context) -> CallOutcome {
        use crate::runtime::durable::CallProgress;
        let Some(j) = journal(ctx) else {
            return self.process(ctx).await;
        };
        let kept = j.call(&self.tc.id);
        let outcome = match kept.progress {
            CallProgress::Finished => {
                return CallOutcome {
                    canceled: kept.outcome.canceled,
                    stop_run: kept.outcome.stop_run,
                    stop_message: kept.outcome.stop_message,
                };
            }
            CallProgress::Recorded => {
                // The batch was cut off once this result was in the
                // session: only its hook, for the call as run, is left.
                if let Some(call) = kept.call {
                    self.tc = call;
                }
                let res = kept.result.unwrap_or_default();
                let (stop_run, stop_message) = self.post_hook(ctx, &res).await;
                CallOutcome {
                    stop_run,
                    stop_message,
                    ..Default::default()
                }
            }
            CallProgress::Started => {
                if self.available && replay_safe(&self.tool) {
                    self.ran_as = kept.call;
                    self.process(ctx).await
                } else {
                    self.error_response(ctx, INTERRUPTED_RESULT).await;
                    CallOutcome::default()
                }
            }
            CallProgress::NotStarted => self.process(ctx).await,
        };
        // Deviation: session writes are async, so deferred results are
        // recorded just before the journal notes the outcome, not in the
        // same step.
        let deferred = std::mem::take(&mut *self.deferred.lock().unwrap());
        for msg in deferred {
            self.add_message_now(ctx, msg).await;
        }
        let r = j
            .call_finished(ctx, &self.tc.id, to_journal_outcome(&outcome), None)
            .await;
        self.note(r);
        let lost = self.journal_err.lock().unwrap().clone();
        if let Some(e) = lost {
            if !ctx.is_cancelled() {
                // The call's progress is not on record, so the run cannot
                // vouch for it later.
                return CallOutcome {
                    stop_run: true,
                    stop_message: format!(
                        "The progress of tool call {:?} could not be recorded: {e}",
                        self.tc.function.name
                    ),
                    ..Default::default()
                };
            }
        }
        outcome
    }

    /// Go `onlyAsBefore`: a call run again after it was cut off mid-run
    /// goes through its hooks again, which may rewrite it differently; its
    /// tool runs only when given what it was given the first time.
    async fn only_as_before(&mut self, ctx: &Context) -> Option<CallOutcome> {
        let ran_as = self.ran_as.as_ref()?;
        if same_invocation(ran_as, &self.tc) {
            return None;
        }
        self.error_response(ctx, INTERRUPTED_RESULT).await;
        Some(CallOutcome::default())
    }

    /// Go `journalStart`: the tool runs only once the journal knows it is
    /// about to; a cancelled run notes nothing more and runs nothing.
    async fn journal_start(&self, ctx: &Context) -> Result<()> {
        let Some(j) = journal(ctx) else {
            return Ok(());
        };
        if ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if let Err(e) = j.call_started(ctx, &self.tc.id, &self.tc).await {
            let msg = e.to_string();
            self.note(Err(e));
            return Err(Error::Other(anyhow::anyhow!("the tool was not run: {msg}")));
        }
        Ok(())
    }

    /// Go `holdTodoOrder`: keeps the batch's other calls off the todo lists
    /// until this call's result is recorded. A nested call records none.
    async fn hold_todo_order(&self) {
        {
            let h = self.todo_hold.lock().unwrap();
            if self.out_of_band || h.guard.is_some() || h.done {
                return;
            }
        }
        let guard = self.d.todo_order.0.clone().lock_owned().await;
        let mut h = self.todo_hold.lock().unwrap();
        // Released (or held by a concurrent use of this call's runtime)
        // while waiting: the guard drops here.
        if !h.done && h.guard.is_none() {
            h.guard = Some(guard);
        }
    }

    /// Go `releaseTodoOrder`.
    fn release_todo_order(&self) {
        let mut h = self.todo_hold.lock().unwrap();
        h.guard = None;
        h.done = true;
    }

    fn agent(&self) -> &str {
        self.d.agent.name()
    }

    /// Go `safetyLabel`: command tools via the pattern classifier,
    /// everything else via MCP annotation hints. Cached after the first
    /// call; a rewritten input resets the cache.
    fn safety_label(&mut self) -> Label {
        if self.label.is_none() {
            let a = &self.tool.annotations;
            self.label = Some(safety::label_tool_call(
                &self.tc.function.name,
                &parse_tool_input(&self.tc.function.arguments),
                a.read_only_hint.unwrap_or(false),
                a.destructive_hint.unwrap_or(false),
            ));
        }
        self.label.clone().unwrap()
    }

    fn policy(&self) -> SafetyPolicy {
        self.sess.read().unwrap().get_safety_policy()
    }

    /// Go `permissionArgs`: for command tools the command the handler will
    /// actually run is mirrored under the canonical "cmd" key, so a
    /// `shell:cmd=rm*` rule cannot be sidestepped via the "command" alias.
    fn permission_args(&self) -> Map<String, Value> {
        let mut args = parse_tool_input(&self.tc.function.arguments);
        if safety::is_command_tool(&self.tc.function.name) {
            let (cmd, ok) = safety::command_arg(&args);
            if ok {
                args.insert("cmd".into(), Value::String(cmd));
            }
        }
        args
    }

    /// Go `permissionCheckers` (tool_dispatch.go): the session's own rules
    /// first, then the team-tier checkers.
    fn checkers(&self) -> Vec<NamedChecker> {
        let mut out = Vec::new();
        if let Some(p) = self.sess.read().unwrap().permissions.clone() {
            out.push(NamedChecker {
                checker: Arc::new(ConfigChecker::new(&p)),
                source: SESSION_PERMISSIONS_SOURCE.into(),
                tier: Tier::Session,
            });
        }
        out.extend(self.d.permissions.iter().cloned());
        out
    }

    /// Go `approvalRequest`.
    fn approval_request(&self, decision: PermissionDecision) -> ApprovalRequest<'_> {
        ApprovalRequest {
            session: self.sess,
            tool: &self.tool,
            call: &self.tc,
            decision,
        }
    }

    fn permission_decision(&mut self) -> PermissionDecision {
        let label = self.safety_label();
        decide(
            self.policy(),
            &label,
            &self.checkers(),
            &self.tc.function.name,
            &self.permission_args(),
        )
    }

    /// Go `decision`: the permission rules and the safety mode decide for
    /// the call, as the runtime user's approval amends it. Reports whether
    /// the context was canceled meanwhile: the verdict must not apply then.
    async fn decision(&mut self, ctx: &Context) -> (PermissionDecision, bool) {
        let d = self.permission_decision();
        let d = match &self.d.approval {
            Some(a) => a.decide(ctx, self.approval_request(d)).await,
            None => d,
        };
        (d, ctx.is_cancelled())
    }

    /// Go `NewHooksInput`.
    fn hooks_input_for(&self, tc: &ToolCall) -> hooks::Input {
        hooks::Input {
            session_id: self.sess.read().unwrap().id.clone(),
            agent_name: self.agent().into(),
            tool_name: tc.function.name.clone(),
            tool_use_id: tc.id.clone(),
            tool_input: serde_json::from_str(&tc.function.arguments).ok(),
            safety_policy: self.policy().as_str().into(),
            ..Default::default()
        }
    }

    /// Go `NewPostToolHooksInput`: the pre-tool input plus the result.
    fn new_post_tool_hooks_input(
        &self,
        tc: &ToolCall,
        res: Option<&ToolCallResult>,
    ) -> hooks::Input {
        let mut input = self.hooks_input_for(tc);
        if let Some(res) = res {
            input.tool_response = res.output.clone();
            input.tool_error = res.is_error;
            input.tool_result_meta = res.meta.clone();
            input.tool_documents = res.documents.clone();
        }
        input
    }

    fn hooks_input(&self) -> hooks::Input {
        self.hooks_input_for(&self.tc)
    }

    /// Go `dispatchHook`: while the call's input is hidden the events carry
    /// no hook text. The hooks executor honours `tool_input_hidden`, which
    /// is what Go's `hookDispatcher.DispatchQuiet` does.
    async fn dispatch_hook(
        &self,
        ctx: &Context,
        event: &str,
        mut input: hooks::Input,
    ) -> Option<hooks::HookResult> {
        let h = self.d.hooks.as_ref()?;
        input.tool_input_hidden = self.hide_input;
        h.dispatch(ctx, &self.d.agent, event, input).await
    }

    /// Go `notifyApproval`: forwards the resolved approval decision to the
    /// HookDispatcher, when one is configured. The call holds the hook
    /// dispatcher directly, so this is also the runtime's
    /// `executeOnToolApprovalDecisionHooks`.
    async fn notify_approval(&mut self, ctx: &Context, decision: &str, source: &str) {
        tracing::debug!(
            tool = %self.tc.function.name,
            decision,
            source,
            "tool approval decision"
        );
        if self.d.hooks.is_none() {
            return;
        }
        let mut input = self.hooks_input_for(&self.reported_call());
        input.decision = decision.into();
        input.decision_source = source.into();
        input.safety_label = self.safety_label().class.as_str().into();
        self.dispatch_hook(ctx, hooks::EVENT_ON_TOOL_APPROVAL_DECISION, input)
            .await;
    }

    /// Go `hookDispatcher.NotifyUserInput`: on_user_input fires just before
    /// the call blocks waiting for the user.
    async fn notify_user_input(&self, ctx: &Context, label: &str) {
        if self.d.hooks.is_none() {
            return;
        }
        let input = hooks::Input {
            reason: label.into(),
            ..self.hooks_input()
        };
        self.dispatch_hook(ctx, hooks::EVENT_ON_USER_INPUT, input)
            .await;
    }

    /// Go `reportedCall`: the call as events, approval hooks and response
    /// transforms see it.
    fn reported_call(&self) -> ToolCall {
        let mut tc = self.tc.clone();
        if self.hide_input {
            tc.function.arguments = "{}".into();
        }
        tc
    }

    fn cancellation_message(&self) -> &'static str {
        match *self.cause.lock().unwrap() {
            Some(BatchCause::CanceledByUser) => {
                "The tool call was canceled because another tool call in the same batch was canceled by the user."
            }
            Some(BatchCause::StoppedByHook) => {
                "The tool call was skipped because a post_tool_use hook signalled run termination."
            }
            None => "The tool call was canceled by the user.",
        }
    }

    fn cancellation_outcome(&self) -> CallOutcome {
        if *self.cause.lock().unwrap() == Some(BatchCause::StoppedByHook) {
            return CallOutcome::default();
        }
        CallOutcome {
            canceled: true,
            ..Default::default()
        }
    }

    /// Go `canceled`: records the cancellation verdict and returns the
    /// matching outcome.
    /// Go `hookCanceled`: a context canceled during hook dispatch ends the
    /// call with the canceled outcome.
    async fn hook_canceled(&mut self, ctx: &Context) -> Option<CallOutcome> {
        if !ctx.is_cancelled() {
            return None;
        }
        tracing::debug!(tool = %self.tc.function.name, "Context cancelled during hook dispatch");
        Some(self.canceled(ctx).await)
    }

    async fn canceled(&mut self, ctx: &Context) -> CallOutcome {
        self.notify_approval(ctx, "canceled", APPROVAL_SOURCE_CONTEXT_CANCELED)
            .await;
        self.error_response(ctx, self.cancellation_message()).await;
        self.cancellation_outcome()
    }

    async fn process(&mut self, ctx: &Context) -> CallOutcome {
        tracing::debug!(agent = self.agent(), tool = %self.tc.function.name, "Processing tool call");
        if ctx.is_cancelled() {
            return self.canceled(ctx).await;
        }
        if !self.available {
            tracing::warn!(agent = self.agent(), tool = %self.tc.function.name, "Tool call for unavailable tool");
            let msg = format!(
                "Tool '{}' is not available. You can only use the tools provided to you.",
                self.tc.function.name
            );
            self.error_response(ctx, &msg).await;
            return CallOutcome::default();
        }
        let exec = if deferred_to_client(&self.tool) {
            Exec::Client
        } else if !self.tool.runtime_handler.is_empty() {
            match self.d.handlers.get(&self.tool.runtime_handler) {
                Some(h) => Exec::Runtime(h.clone()),
                None => {
                    let msg = format!(
                        "Runtime handler {:?} is unavailable.",
                        self.tool.runtime_handler
                    );
                    self.error_response(ctx, &msg).await;
                    return CallOutcome::default();
                }
            }
        } else if self.tool.handler.is_none() {
            let msg = format!("Tool {:?} has no handler.", self.tool.name);
            self.error_response(ctx, &msg).await;
            return CallOutcome::default();
        } else {
            Exec::Toolset
        };
        self.approve_and_run(ctx, Approved::Exec(&exec)).await
    }

    /// Go `approveAndRun`: input transforms → mandatory guards → legacy
    /// preempt hooks → permission rules / safety mode → legacy approval
    /// hooks → user confirmation. Approval hooks only run when the safety
    /// mode asks, not on auto-approved calls.
    pub(crate) async fn approve_and_run(
        &mut self,
        ctx: &Context,
        action: Approved<'_>,
    ) -> CallOutcome {
        let action = &action;
        if let (o, true) = self.transform_tool_input(ctx).await {
            return o;
        }
        if let (o, true) = self.run_tool_guards(ctx, action).await {
            return o;
        }

        // Stage 1: custom rules + (mode × label) table, then the runtime
        // user's approval.
        let (decision, canceled) = self.decision(ctx).await;
        if canceled {
            return self.canceled(ctx).await;
        }

        match decision.outcome {
            PermissionOutcome::Allow => {
                // A delegation wrapper is safe by itself, but its child can
                // write. Balanced used to route it through the default
                // pre_tool_use lane because the wrapper had no read-only
                // hint. Keep that veto, and an explicit ask, without
                // restoring the automatic prompt.
                if self.tool.delegation
                    && decision.reason == PermissionReason::Mode
                    && self.policy() == SafetyPolicy::Balanced
                {
                    if let Some(o) = self.consult_pre_tool_use(ctx, action).await {
                        return o;
                    }
                }
                self.log_allow(&decision);
                self.notify_approval(ctx, "allow", &allow_source_for_decision(&decision))
                    .await;
                return self.on_approved(ctx, action).await;
            }
            PermissionOutcome::Deny => {
                self.notify_approval(ctx, "deny", &deny_source_for_decision(&decision))
                    .await;
                let msg = deny_error_message(&decision, &self.tc.function.name);
                self.error_response(ctx, &msg).await;
                return CallOutcome::default();
            }
            // Explicit ask pattern from a checker: skip the hook and prompt
            // the user directly. The user is the source of truth for these
            // calls.
            PermissionOutcome::Ask if decision.reason == PermissionReason::Checker => {
                return self.ask_user(ctx, action).await;
            }
            PermissionOutcome::Ask => {}
        }

        // Stage 2: the mode said Ask — consult the pre_tool_use hook chain.
        if let Some(o) = self.consult_pre_tool_use(ctx, action).await {
            return o;
        }

        // Stage 3: legacy default only — read-only tools never prompted
        // before safety modes existed, and sessions that never chose a mode
        // keep that contract.
        let label = self.safety_label();
        if decision.reason == PermissionReason::Mode
            && legacy_read_only_auto_approve(self.policy(), &label)
        {
            self.notify_approval(ctx, "allow", APPROVAL_SOURCE_READ_ONLY_HINT)
                .await;
            return self.on_approved(ctx, action).await;
        }
        self.ask_user(ctx, action).await
    }

    /// Every Go `runTool` call site marks the call approved before running.
    async fn on_approved(&mut self, ctx: &Context, action: &Approved<'_>) -> CallOutcome {
        self.approved = true;
        match action {
            Approved::Exec(e) => self.run_tool(ctx, e).await,
            Approved::Capture(out) => {
                let (res, stop) = self.invoke(ctx, &Exec::Toolset).await;
                *out.lock().unwrap() = Some(res.clone());
                if let Some(s) = stop {
                    // The run stops on this result: no hook follows it.
                    return CallOutcome {
                        stop_run: true,
                        stop_message: s.message,
                        ..Default::default()
                    };
                }
                let (stop, msg) = self.post_hook(ctx, &res).await;
                CallOutcome {
                    stop_run: stop,
                    stop_message: msg,
                    ..Default::default()
                }
            }
            Approved::Mark => CallOutcome::default(),
        }
    }

    // -- tool_hooks.go lanes ------------------------------------------

    /// Go `transformToolInput`: runs once, before any guard, classifier, or
    /// permission rule.
    async fn transform_tool_input(&mut self, ctx: &Context) -> (CallOutcome, bool) {
        if self.d.hooks.is_none() {
            return (CallOutcome::default(), false);
        }
        let mut input = self.hooks_input();
        input.tool_category = self.tool.category.clone();
        let result = self
            .dispatch_hook(ctx, hooks::EVENT_TOOL_INPUT_TRANSFORM, input)
            .await;
        if let Some(outcome) = self.hook_canceled(ctx).await {
            return (outcome, true);
        }
        let Some(result) = result else {
            return (CallOutcome::default(), false);
        };
        if !result.allowed {
            self.block_tool_hook(
                ctx,
                hooks::EVENT_TOOL_INPUT_TRANSFORM,
                APPROVAL_SOURCE_TOOL_INPUT_TRANSFORM_DENY,
                &result.message,
            )
            .await;
            return (CallOutcome::default(), true);
        }
        // Go blocks on a marshal error; the seam hands over parsed JSON
        // values, so the rewrite is always applicable.
        self.apply_hook_modified_input(&result);
        (CallOutcome::default(), false)
    }

    /// Go `consultToolGuard`: dispatches the guard lane once and caches the
    /// verdict.
    async fn consult_tool_guard(&mut self, ctx: &Context) -> Option<hooks::HookResult> {
        if !self.guard_computed {
            self.guard_computed = true;
            if self.d.hooks.is_some() {
                let mut input = self.hooks_input();
                input.tool_category = self.tool.category.clone();
                self.guard_result = self
                    .dispatch_hook(ctx, hooks::EVENT_TOOL_GUARD, input)
                    .await;
            }
        }
        self.guard_result.clone()
    }

    fn tool_guard_asks(&self) -> bool {
        self.guard_result
            .as_ref()
            .is_some_and(|r| r.decision == Decision::Ask)
    }

    fn pre_yolo_asks(&self) -> bool {
        self.pre_yolo_result
            .as_ref()
            .is_some_and(|r| r.decision == Decision::Ask)
    }

    /// Go `mandatoryAsk`.
    fn mandatory_ask(&self) -> bool {
        self.tool_guard_asks() || self.rewritten_input_ask
    }

    /// Go `consultMandatoryHooks`: evaluates both guard lanes without
    /// approving or prompting.
    async fn consult_mandatory_hooks(&mut self, ctx: &Context) -> (CallOutcome, bool) {
        let guard = self.consult_tool_guard(ctx).await;
        if let Some(outcome) = self.hook_canceled(ctx).await {
            return (outcome, true);
        }
        if let Some(g) = &guard {
            if !g.allowed || g.decision == Decision::Deny {
                let reason = or_first(&g.message, &g.decision_reason);
                self.block_tool_hook(
                    ctx,
                    hooks::EVENT_TOOL_GUARD,
                    APPROVAL_SOURCE_TOOL_GUARD_DENY,
                    &reason,
                )
                .await;
                return (CallOutcome::default(), true);
            }
        }
        let preempt = self.consult_pre_tool_use_pre_yolo(ctx).await;
        if let Some(outcome) = self.hook_canceled(ctx).await {
            return (outcome, true);
        }
        if let Some(p) = &preempt {
            if !p.allowed || p.decision == Decision::Deny {
                let reason = or_first(&p.message, &p.decision_reason);
                // Go reports a preempt-yolo deny as the pre_tool_use lane.
                self.block_tool_hook(
                    ctx,
                    hooks::EVENT_PRE_TOOL_USE,
                    APPROVAL_SOURCE_PRE_TOOL_USE_HOOK_DENY,
                    &reason,
                )
                .await;
                return (CallOutcome::default(), true);
            }
        }
        (CallOutcome::default(), false)
    }

    /// Go `runToolGuards`.
    async fn run_tool_guards(
        &mut self,
        ctx: &Context,
        action: &Approved<'_>,
    ) -> (CallOutcome, bool) {
        if let (o, true) = self.consult_mandatory_hooks(ctx).await {
            return (o, true);
        }

        if self.tool_guard_asks() {
            // A mandatory ask cannot turn a denial into approval.
            let (decision, canceled) = self.decision(ctx).await;
            if canceled {
                return (self.canceled(ctx).await, true);
            }
            if decision.outcome == PermissionOutcome::Deny {
                self.notify_approval(ctx, "deny", &deny_source_for_decision(&decision))
                    .await;
                let msg = deny_error_message(&decision, &self.tc.function.name);
                self.error_response(ctx, &msg).await;
                return (CallOutcome::default(), true);
            }
            return (self.ask_user(ctx, action).await, true);
        }
        if self.pre_yolo_asks() {
            // Preserve the legacy exception for informed session-scoped
            // grants.
            if self.session_permissions_allow() {
                self.notify_approval(ctx, "allow", APPROVAL_SOURCE_SESSION_PERMISSIONS_ALLOW)
                    .await;
                return (self.on_approved(ctx, action).await, true);
            }
            return (self.ask_user(ctx, action).await, true);
        }
        (CallOutcome::default(), false)
    }

    /// Go `recheckRewrittenInput`: revalidation may deny or require fresh
    /// approval, but never auto-approve.
    async fn recheck_rewritten_input(
        &mut self,
        ctx: &Context,
        action: &Approved<'_>,
    ) -> Option<CallOutcome> {
        self.guard_computed = false;
        self.pre_yolo_computed = false;
        if let (o, true) = self.consult_mandatory_hooks(ctx).await {
            return Some(o);
        }
        let (decision, canceled) = self.decision(ctx).await;
        if canceled {
            return Some(self.canceled(ctx).await);
        }
        if decision.outcome == PermissionOutcome::Deny {
            self.notify_approval(ctx, "deny", &deny_source_for_decision(&decision))
                .await;
            let msg = deny_error_message(&decision, &self.tc.function.name);
            self.error_response(ctx, &msg).await;
            return Some(CallOutcome::default());
        }
        self.rewritten_input_ask = self.rewritten_input_ask
            || self.tool_guard_asks()
            || self.pre_yolo_asks()
            || (decision.outcome == PermissionOutcome::Ask
                && decision.reason != PermissionReason::Mode);
        if self.rewritten_input_ask {
            return Some(self.ask_user(ctx, action).await);
        }
        None
    }

    /// Go `blockToolHook`: the reason may quote the hidden input, so neither
    /// the log, the response transforms nor the caller get it while hidden.
    async fn block_tool_hook(&mut self, ctx: &Context, event: &str, source: &str, reason: &str) {
        let mut message = format!("The tool call was rejected by a {event} hook.");
        let reason = if self.hide_input {
            String::new()
        } else {
            reason.trim().to_string()
        };
        if !reason.is_empty() {
            message.push_str(" Reason: ");
            message.push_str(&reason);
        }
        tracing::debug!(
            tool = %self.tc.function.name,
            event,
            reason = %reason,
            "Tool blocked by hook"
        );
        self.notify_approval(ctx, "deny", source).await;
        self.d.emitter.emit_hook_blocked(
            self.reported_call(),
            self.tool.clone(),
            &message,
            self.agent(),
        );
        self.error_response(ctx, &message).await;
    }

    /// Go `consultPreToolUsePreYolo`: dispatches the preempt-yolo lane of
    /// the pre_tool_use hook chain and caches the verdict. The preempt lane
    /// runs BEFORE the deterministic approval pipeline so a deny/ask verdict
    /// here cannot be bypassed by auto-approval rules (except an informed
    /// session-scoped grant overriding an Ask).
    async fn consult_pre_tool_use_pre_yolo(&mut self, ctx: &Context) -> Option<hooks::HookResult> {
        if self.pre_yolo_computed {
            return self.pre_yolo_result.clone();
        }
        self.pre_yolo_computed = true;
        if self.d.hooks.is_some() {
            self.pre_yolo_result = self
                .dispatch_hook(ctx, hooks::EVENT_PRE_TOOL_USE_PRE_YOLO, self.hooks_input())
                .await;
        }
        self.pre_yolo_result.clone()
    }

    /// Go `consultPreToolUseHook`: fires the pre_tool_use hook chain in the
    /// approval flow, before the user is asked. Returns `Some(outcome)` when
    /// the hook produced a definitive verdict (Deny / Allow / Ask) or a
    /// rewrite was rechecked into one; `None` when the caller should fall
    /// through to the read-only hint / user prompt.
    async fn consult_pre_tool_use(
        &mut self,
        ctx: &Context,
        action: &Approved<'_>,
    ) -> Option<CallOutcome> {
        self.d.hooks.as_ref()?;
        let result = self
            .dispatch_hook(ctx, hooks::EVENT_PRE_TOOL_USE, self.hooks_input())
            .await;
        if ctx.is_cancelled() {
            return Some(self.canceled(ctx).await);
        }
        let result = result?;

        // Apply UpdatedInput first so subsequent paths see the rewritten
        // args.
        let changed = self.apply_hook_modified_input(&result);

        if !result.allowed {
            let reason = or_first(&result.message, &result.decision_reason);
            self.block_tool_hook(
                ctx,
                hooks::EVENT_PRE_TOOL_USE,
                APPROVAL_SOURCE_PRE_TOOL_USE_HOOK_DENY,
                &reason,
            )
            .await;
            return Some(CallOutcome::default());
        }

        if changed {
            self.rewritten_input_ask = result.decision == Decision::Ask;
            // Legacy hooks can rewrite after approval checks. Recheck the
            // actual arguments once, without rerunning transforms or
            // approval helpers.
            if let Some(o) = self.recheck_rewritten_input(ctx, action).await {
                return Some(o);
            }
        }

        match result.decision {
            Decision::Allow => {
                tracing::debug!(
                    tool = %self.tc.function.name,
                    reason = %result.decision_reason,
                    "Tool auto-approved by pre_tool_use hook"
                );
                self.notify_approval(ctx, "allow", APPROVAL_SOURCE_PRE_TOOL_USE_HOOK_ALLOW)
                    .await;
                Some(self.on_approved(ctx, action).await)
            }
            Decision::Ask => {
                tracing::debug!(
                    tool = %self.tc.function.name,
                    reason = %result.decision_reason,
                    "pre_tool_use hook escalated to user"
                );
                Some(self.ask_user(ctx, action).await)
            }
            _ => None,
        }
    }

    /// Go `applyHookModifiedInput`: replaces arguments with the executor's
    /// complete patched input. Reports whether the call actually changed —
    /// the canonical-JSON compare keeps formatting-only rewrites from
    /// rerunning guards.
    fn apply_hook_modified_input(&mut self, result: &hooks::HookResult) -> bool {
        let Some(m) = &result.modified_input else {
            return false;
        };
        let updated = Value::Object(m.clone());
        let original = parse_tool_input(&self.tc.function.arguments);
        if canonical(&Value::Object(original)) == canonical(&updated) {
            self.tc.function.arguments = updated.to_string();
            return false;
        }
        self.tc.function.arguments = updated.to_string();
        self.label = None;
        true
    }

    /// Go `sessionPermissionsAllow`: reports whether the session-scoped
    /// permission layer explicitly allows this call. That layer is
    /// populated by the interactive "T = always allow this tool" grant and
    /// the session-permissions API/template — informed, session-scoped
    /// opt-ins — as opposed to the team/config layer and the blanket --yolo,
    /// both of which the preempt-yolo lane must keep guarding.
    ///
    /// For the command tools a matching allow pattern is necessary but not
    /// sufficient: the generic matcher's trailing-* patterns are plain
    /// prefix matches, so the "T = always allow mkdir*" grant would also
    /// cover "mkdir x && rm -rf ~". Silencing a safety verdict demands the
    /// stricter word-boundary, no-metacharacter reading.
    fn session_permissions_allow(&self) -> bool {
        let Some(perms) = self.sess.read().unwrap().permissions.clone() else {
            return false;
        };
        let args = self.permission_args();
        let hargs: HashMap<String, Value> =
            args.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let checker =
            RulesChecker::from_rules(perms.allow.clone(), perms.ask.clone(), perms.deny.clone());
        if checker.check_with_args(&self.tc.function.name, Some(&hargs)) != RulesDecision::Allow {
            return false;
        }
        if safety::is_command_tool(&self.tc.function.name) {
            return command_grant_covers_call(&self.tc.function.name, &perms.allow, &hargs);
        }
        true
    }

    /// Go `logAllow`.
    fn log_allow(&self, d: &PermissionDecision) {
        let msg = match d.reason {
            PermissionReason::Mode => "Tool auto-approved by safety mode",
            PermissionReason::Checker => "Tool auto-approved by permissions",
            PermissionReason::Approver => "Tool auto-approved by the runtime's approval",
        };
        tracing::debug!(tool = %self.tc.function.name, source = %d.source, "{msg}");
    }

    // -- askUser lane --------------------------------------------------

    /// Go `askUser`: sends a confirmation event and waits for the user's
    /// response on the resume channel or for ctx cancellation. Only called
    /// when no permission rule auto-approved the tool.
    ///
    /// permission_request hooks fire first unless a mandatory guard asked,
    /// and may short-circuit the prompt with an explicit allow or deny
    /// verdict; returning nothing falls through to the interactive
    /// confirmation. The permission_request chain is SKIPPED entirely when
    /// the preempt-yolo lane of pre_tool_use produced an Ask verdict —
    /// that's the whole point of the lane preempting --yolo, and letting a
    /// policy-level permission_request hook auto-allow the call would
    /// unwind that protection.
    async fn ask_user(&mut self, ctx: &Context, action: &Approved<'_>) -> CallOutcome {
        // The runtime user's approval may answer instead. A mandatory ask
        // reaches here before the rules: they come with the request.
        if let Some(a) = self.d.approval.clone() {
            let d = self.permission_decision();
            let answer = a.answer(ctx, self.approval_request(d)).await;
            if ctx.is_cancelled() {
                return self.canceled(ctx).await;
            }
            if let Some(ans) = answer {
                if ans.outcome == PermissionOutcome::Allow {
                    self.notify_approval(ctx, "allow", &allow_source_for_decision(&ans))
                        .await;
                    return self.on_approved(ctx, action).await;
                }
                self.notify_approval(ctx, "deny", &deny_source_for_decision(&ans))
                    .await;
                let msg = deny_error_message(&ans, &self.tc.function.name);
                self.error_response(ctx, &msg).await;
                return CallOutcome::default();
            }
        }

        let mut hook_meta = None;
        if !self.mandatory_ask() && !self.pre_yolo_asks() {
            match self.run_permission_request_hook(ctx, action).await {
                PermissionRequestHook::Handled(o) => return o,
                PermissionRequestHook::Meta(m) => hook_meta = m,
                PermissionRequestHook::None => {}
            }
        }

        // Non-interactive sessions (eval, MCP serve, A2A adapter) have no
        // Resume listener. Blocking on the select below would hang forever.
        // The deterministic safe answer is Deny. ToolApproval is the narrow
        // exception: a NonInteractive session that opted into out-of-band
        // confirmation (the A2A INPUT_REQUIRED flow) does have a Resume
        // listener across request boundaries.
        let (non_interactive, tool_approval) = {
            let s = self.sess.read().unwrap();
            (s.non_interactive, s.tool_approval)
        };
        if non_interactive && !tool_approval {
            self.notify_approval(ctx, "deny", APPROVAL_SOURCE_NON_INTERACTIVE_DENY)
                .await;
            let msg = format!(
                "Tool '{}' requires user confirmation but the session is non-interactive.",
                self.tc.function.name
            );
            self.error_response(ctx, &msg).await;
            return CallOutcome::default();
        }

        // ResumeRequest has no tool-call ID, so only one confirmation can be
        // visible and waiting on the shared channel at a time (Go
        // `confirmationMutex`: the resume channel's lock is the shared one).
        let mut rx = self.d.resume.lock().await;
        let (decision, settled) = self.decision_after_confirmation_wait(ctx).await;
        if ctx.is_cancelled() {
            return self.canceled(ctx).await;
        }
        if settled {
            drop(rx);
            if decision.outcome == PermissionOutcome::Deny {
                self.notify_approval(ctx, "deny", &deny_source_for_decision(&decision))
                    .await;
                let msg = deny_error_message(&decision, &self.tc.function.name);
                self.error_response(ctx, &msg).await;
                return CallOutcome::default();
            }
            self.log_allow(&decision);
            self.notify_approval(ctx, "allow", &allow_source_for_decision(&decision))
                .await;
            return self.on_approved(ctx, action).await;
        }

        // Go PrepareConfirmation (the runtime's armResume): runs under the
        // confirmation lock, after `prompted` and before the event.
        self.prompted = true;
        if let Some(prepare) = &self.d.prepare_confirmation {
            prepare(&mut rx);
        }
        self.d.emitter.emit(Event::ToolCallConfirmation {
            ctx: AgentContext::new(self.agent()),
            tool_call: self.tc.clone(),
            tool_definition: self.tool.clone(),
            metadata: self.confirmation_metadata(hook_meta),
        });
        self.notify_user_input(ctx, "tool confirmation").await;
        let req = tokio::select! {
            r = rx.recv() => r,
            _ = ctx.cancelled() => None,
        };
        drop(rx);
        match req {
            Some(req) if !ctx.is_cancelled() => self.handle_resume(ctx, req, action).await,
            _ => self.canceled(ctx).await,
        }
    }

    /// Go `decisionAfterConfirmationWait`: reports whether a decision
    /// settled the call while it waited for the confirmation lock, sparing
    /// the prompt.
    async fn decision_after_confirmation_wait(
        &mut self,
        ctx: &Context,
    ) -> (PermissionDecision, bool) {
        if !self.mandatory_ask() && self.pre_yolo_asks() {
            // Even under a preempt-yolo Ask, a session-scoped allow grant
            // that landed while we were blocked on the resume channel (e.g.
            // a concurrent "always allow this tool" decision) is an informed
            // opt-in and takes effect. Mirrors run_tool_guards' preempt-Ask
            // exception: the safety mode and the team/config layer stay
            // subordinate.
            if self.session_permissions_allow() {
                return (
                    PermissionDecision {
                        outcome: PermissionOutcome::Allow,
                        reason: PermissionReason::Checker,
                        source: SESSION_PERMISSIONS_SOURCE.into(),
                    },
                    true,
                );
            }
            return (
                PermissionDecision {
                    outcome: PermissionOutcome::Ask,
                    reason: PermissionReason::Mode,
                    source: String::new(),
                },
                false,
            );
        }
        // A mode escalation, grant or denial may have landed while this call
        // was queued behind another confirmation; a mandatory ask still
        // needs the user unless denied. The legacy read-only fast path is
        // deliberately NOT rechecked here.
        let (decision, canceled) = self.decision(ctx).await;
        if canceled {
            return (decision, false);
        }
        match decision.outcome {
            PermissionOutcome::Deny => (decision, true),
            PermissionOutcome::Allow => (decision, !self.mandatory_ask()),
            PermissionOutcome::Ask => (decision, false),
        }
    }

    /// Go `runPermissionRequestHook`.
    async fn run_permission_request_hook(
        &mut self,
        ctx: &Context,
        action: &Approved<'_>,
    ) -> PermissionRequestHook {
        if self.d.hooks.is_none() {
            return PermissionRequestHook::None;
        }
        let result = self
            .dispatch_hook(ctx, hooks::EVENT_PERMISSION_REQUEST, self.hooks_input())
            .await;
        if ctx.is_cancelled() {
            return PermissionRequestHook::Handled(self.canceled(ctx).await);
        }
        let Some(result) = result else {
            return PermissionRequestHook::None;
        };
        if !result.allowed {
            self.block_tool_hook(
                ctx,
                hooks::EVENT_PERMISSION_REQUEST,
                APPROVAL_SOURCE_PERMISSION_REQUEST_HOOK_DENY,
                &result.message,
            )
            .await;
            return PermissionRequestHook::Handled(CallOutcome::default());
        }
        if result.permission_allowed {
            tracing::debug!(
                tool = %self.tc.function.name,
                reason = %result.decision_reason,
                "Tool auto-approved by permission_request hook"
            );
            self.notify_approval(ctx, "allow", APPROVAL_SOURCE_PERMISSION_REQUEST_HOOK_ALLOW)
                .await;
            return PermissionRequestHook::Handled(self.on_approved(ctx, action).await);
        }
        // Not a verdict: the hook may still have contributed metadata for
        // the confirmation prompt.
        PermissionRequestHook::Meta(result.metadata)
    }

    /// Go `confirmationMetadata`: merges the tool's static metadata with
    /// the per-call metadata contributed by permission_request, the
    /// runtime's own safety label, and the preempt-yolo lane and tool_guard
    /// of pre_tool_use. Merge order — and therefore key-clash precedence:
    ///
    /// tool static < permission_request < safety label < pre_tool_use
    /// (preempt_yolo) < tool_guard
    fn confirmation_metadata(
        &mut self,
        permission_meta: Option<BTreeMap<String, String>>,
    ) -> BTreeMap<String, String> {
        let mut merged: BTreeMap<String, String> = self.tool.metadata.clone();
        if let Some(m) = permission_meta {
            for (k, v) in m {
                merged.insert(k, v);
            }
        }
        for (k, v) in self.safety_label().metadata() {
            merged.insert(k, v);
        }
        if let Some(m) = self
            .pre_yolo_result
            .as_ref()
            .and_then(|r| r.metadata.as_ref())
        {
            for (k, v) in m {
                merged.insert(k.clone(), v.clone());
            }
        }
        if let Some(m) = self.guard_result.as_ref().and_then(|r| r.metadata.as_ref()) {
            for (k, v) in m {
                merged.insert(k.clone(), v.clone());
            }
        }
        merged
    }

    /// Go `handleResume` + `resumeVerdict`.
    async fn handle_resume(
        &mut self,
        ctx: &Context,
        req: ResumeRequest,
        action: &Approved<'_>,
    ) -> CallOutcome {
        let (approved, source) = resume_verdict(self.sess, &req, &self.tc.function.name);
        if approved {
            self.notify_approval(ctx, "allow", source).await;
            return self.on_approved(ctx, action).await;
        }
        // An unknown resume type reports "not approved" with an empty
        // source: the pending action is dropped without a rejection message.
        if source == APPROVAL_SOURCE_USER_REJECTED {
            self.notify_approval(ctx, "deny", source).await;
            let mut msg = "The user rejected the tool call.".to_string();
            let reason = req.reason.trim();
            if !reason.is_empty() {
                msg.push_str(" Reason: ");
                msg.push_str(reason);
            }
            self.error_response(ctx, &msg).await;
        }
        CallOutcome::default()
    }

    // -- execution ------------------------------------------------------

    async fn run_tool(&mut self, ctx: &Context, exec: &Exec) -> CallOutcome {
        if let Some(outcome) = self.only_as_before(ctx).await {
            return outcome;
        }
        match exec {
            Exec::Client => self.defer_to_client(),
            Exec::Runtime(_) => self.run_handler(ctx, exec).await,
            Exec::Toolset => self.run_toolset(ctx, exec).await,
        }
    }

    /// Go `deferToClient`: the client runs the call; announcing it is all
    /// the runtime does.
    fn defer_to_client(&self) -> CallOutcome {
        self.d
            .emitter
            .emit_tool_call(self.tc.clone(), self.tool.clone(), self.agent());
        CallOutcome::default()
    }

    /// Go `runHandler`: post_tool_use does not fire for runtime-managed
    /// handlers, they are internal plumbing, not user-configurable tools.
    async fn run_handler(&self, ctx: &Context, exec: &Exec) -> CallOutcome {
        let (_, stop) = self.invoke(ctx, exec).await;
        match stop {
            Some(s) => CallOutcome {
                stop_run: true,
                stop_message: s.message,
                ..Default::default()
            },
            None => CallOutcome::default(),
        }
    }

    /// Go `runToolset`: the toolset handler, then post_tool_use.
    async fn run_toolset(&self, ctx: &Context, exec: &Exec) -> CallOutcome {
        self.hook_follows
            .store(self.d.hooks.is_some(), std::sync::atomic::Ordering::SeqCst);
        let (res, stop) = self.invoke(ctx, exec).await;
        if let Some(s) = stop {
            return CallOutcome {
                stop_run: true,
                stop_message: s.message,
                ..Default::default()
            };
        }
        let (stop, msg) = self.post_hook(ctx, &res).await;
        CallOutcome {
            stop_run: stop,
            stop_message: msg,
            ..Default::default()
        }
    }

    /// Go `callRuntime.RunTool`: reports a nested invocation without
    /// recording a model-facing response. The session store keeps what a
    /// todo call writes: its input is transformed as the agent's, so
    /// redact_secrets scrubs a value the script computed. No event has
    /// carried that input yet: a denial reports the call without it.
    async fn run_nested_tool(
        &self,
        ctx: &Context,
        tc: ToolCall,
        tool: Tool,
    ) -> Result<ToolCallResult> {
        let mut child = Call::new(self.d, self.sess, tc, tool.clone(), true, true, self.cause);
        if tool.category == "todo" {
            child.hide_input = true;
            let (_, blocked) = child.transform_tool_input(ctx).await;
            if blocked {
                return Ok(ToolCallResult::error(child.last_error.clone()));
            }
            child.hide_input = false;
        }
        child
            .d
            .emitter
            .emit_tool_call(child.tc.clone(), tool.clone(), child.agent());
        let res = match &tool.handler {
            Some(h) => {
                let rt = CallRuntime { c: &child };
                h.call(ctx, &child.tc, &rt).await
            }
            None => Err(Error::Tool {
                name: tool.name.clone(),
                message: "no handler".into(),
            }),
        };
        let mut response = match &res {
            Ok(r) => r.clone(),
            Err(e) => ToolCallResult::error(e.to_string()),
        };
        let (output, meta, documents) = child
            .transform_tool_result(
                ctx,
                std::mem::take(&mut response.output),
                response.is_error,
                response.meta.clone(),
                std::mem::take(&mut response.documents),
            )
            .await;
        response.output = output;
        response.meta = meta;
        response.documents = documents;
        child.d.emitter.emit_tool_call_response(
            &child.tc.id,
            tool.clone(),
            Some(response.clone()),
            &response.output,
            child.agent(),
        );
        // Go returns the handler's raw result and error; the transformed
        // response only feeds the events.
        res
    }

    /// Go `invoke`: ToolCall event, run, translate errors, response
    /// transform, response event, record the result. Returns the stop
    /// verdict a nested RunTool / ConfirmAndRun raised. It is the only place
    /// a model-requested tool call runs; nested invocations and gate actions
    /// run outside it.
    async fn invoke(&self, ctx: &Context, exec: &Exec) -> (ToolCallResult, Option<StopRunError>) {
        self.d
            .emitter
            .emit_tool_call(self.tc.clone(), self.tool.clone(), self.agent());
        let rt = CallRuntime { c: self };
        // Go measures only runtime-managed handlers; toolset calls report 0.
        let started = std::time::Instant::now();
        let res = match self.journal_start(ctx).await {
            Err(e) => Err(e),
            Ok(()) => match exec {
                Exec::Runtime(h) => h.call(ctx, self.sess, &self.tc, &rt).await,
                Exec::Toolset => match &self.tool.handler {
                    Some(h) => h.call(ctx, &self.tc, &rt).await,
                    None => Err(Error::Tool {
                        name: self.tool.name.clone(),
                        message: "no handler".into(),
                    }),
                },
                Exec::Client => unreachable!("client calls are not invoked"),
            },
        };
        let duration = match exec {
            Exec::Runtime(_) => started.elapsed(),
            _ => std::time::Duration::ZERO,
        };
        let call_err = res.as_ref().err().map(|e| anyhow::anyhow!("{e}"));
        let sid = self.sess.read().unwrap().id.clone();
        ruagent_platform::telemetry::context::record_tool_call(
            ctx,
            &self.tc.function.name,
            &sid,
            self.agent(),
            duration,
            call_err.as_ref(),
        );
        let (mut res, stop) = match res {
            Ok(r) => (r, None),
            Err(e) => match stop_run_from(&e) {
                // The run stops on this result: no hook follows it.
                Some(s) => (ToolCallResult::error(s.to_string()), Some(s)),
                None => (self.translate_error(ctx, e), None),
            },
        };
        // tool_response_transform fires here — before event emission, the
        // chat-message record and the post_tool_use hook input — so any
        // rewrite reaches every downstream consumer in one shot.
        let (output, meta, documents) = self
            .transform_tool_result(
                ctx,
                std::mem::take(&mut res.output),
                res.is_error,
                res.meta.clone(),
                std::mem::take(&mut res.documents),
            )
            .await;
        res.output = output;
        res.meta = meta;
        res.documents = documents;
        self.d.emitter.emit_tool_call_response(
            &self.tc.id,
            self.tool.clone(),
            Some(res.clone()),
            &res.output,
            self.agent(),
        );
        if !self.out_of_band {
            self.record_tool_response(ctx, &res).await;
        }
        (res, stop)
    }

    fn translate_error(&self, ctx: &Context, err: Error) -> ToolCallResult {
        if matches!(err, Error::Cancelled) || ctx.is_cancelled() {
            return ToolCallResult::error(self.cancellation_message());
        }
        if matches!(err, Error::CallTimeout(_)) {
            return ToolCallResult::error(err.to_string());
        }
        tracing::error!(tool = %self.tc.function.name, error = %err, "Error calling tool");
        ToolCallResult::error(format!("Error calling tool: {err}"))
    }

    /// Go `applyToolResponseTransform`: fires the tool_response_transform
    /// event for the supplied payload and returns either the hook-supplied
    /// rewrite or the payload unchanged. `is_error` is forwarded so handlers
    /// can tell a real result apart from a synthesised dispatcher error
    /// response.
    pub(crate) async fn apply_tool_response_transform(
        &self,
        ctx: &Context,
        payload: String,
        is_error: bool,
    ) -> String {
        let (output, _, _) = self
            .transform_tool_result(ctx, payload, is_error, None, Vec::new())
            .await;
        output
    }

    /// Go `transformToolResult`: fires the tool_response_transform event and
    /// returns the hook-supplied rewrites for the textual output, the
    /// display metadata and the inline document attachments. Documents ride
    /// through the transform because emission and record both read them off
    /// the result: skipping them leaks attachment text verbatim into the
    /// event stream and the persisted session.
    async fn transform_tool_result(
        &self,
        ctx: &Context,
        payload: String,
        is_error: bool,
        meta: Option<Value>,
        documents: Vec<DocumentContent>,
    ) -> (String, Option<Value>, Vec<DocumentContent>) {
        let mut output = payload.clone();
        let mut meta = meta;
        let mut documents = documents;
        // Go validates the meta by marshalling it (invalid data must not
        // prevent hooks from scrubbing the textual output); a serde Value is
        // always valid JSON, so there is nothing to check.
        if self.d.hooks.is_some() {
            let mut input = self.hooks_input_for(&self.reported_call());
            input.tool_response = payload;
            input.tool_error = is_error;
            input.tool_result_meta = meta.clone();
            input.tool_documents = documents.clone();
            input.tool_category = self.tool.category.clone();
            let result = self
                .dispatch_hook(ctx, hooks::EVENT_TOOL_RESPONSE_TRANSFORM, input)
                .await;
            // A canceled hook can discard its rewrite; never fall back to
            // the untransformed payload.
            if ctx.is_cancelled() {
                output = self.cancellation_message().to_string();
                meta = None;
                documents = Vec::new();
            } else if let Some(r) = result {
                if let Some(m) = &r.updated_tool_result_meta {
                    meta = Some(m.clone());
                }
                if let Some(o) = &r.updated_tool_response {
                    output = o.clone();
                }
                if let Some(d) = &r.updated_tool_documents {
                    documents = d.clone();
                }
            }
        }
        // Go's defer: the size bound applies after hooks, always.
        output = bound_tool_result(
            &self.tool.category,
            &self.tool.name,
            &output,
            "The full result was not saved by the output limiter; narrow the tool query to retrieve the part you need.",
        );
        (output, meta, documents)
    }

    /// Go `recordToolResponse`: builds the chat message for a successful (or
    /// error-translated) tool result and adds it to the session.
    ///
    /// Deviation: Go attaches `res.Meta` and, when images/documents are
    /// present, a `MultiContent` built by
    /// `chat.BuildToolResultMultiContent`. The Rust core has no
    /// MultiContent builder, so the parts are assembled here (text +
    /// document + image parts, same order and bounds as Go).
    async fn record_tool_response(&self, ctx: &Context, res: &ToolCallResult) {
        // Tool response content must not be empty for API compatibility.
        let content = if res.output.trim().is_empty() {
            "(no output)".to_string()
        } else {
            res.output.clone()
        };
        let multi_content = if res.images.is_empty() && res.documents.is_empty() {
            Vec::new()
        } else {
            tool_result_parts(&content, &res.documents, &res.images)
        };
        let msg = ChatMessage {
            role: MessageRole::Tool,
            content,
            tool_call_id: self.tc.id.clone(),
            is_error: res.is_error,
            tool_result_meta: res.meta.clone(),
            multi_content,
            created_at: session::now_rfc3339(),
            ..Default::default()
        };
        self.add_message(ctx, msg, Some(res)).await;
    }

    /// Go `postHook`: fires the post-tool-use hook. A terminating verdict is
    /// propagated via the (stop, message) return.
    pub(crate) async fn post_hook(&self, ctx: &Context, res: &ToolCallResult) -> (bool, String) {
        let input = self.new_post_tool_hooks_input(&self.tc, Some(res));
        match self
            .dispatch_hook(ctx, hooks::EVENT_POST_TOOL_USE, input)
            .await
        {
            Some(r) if !r.allowed => (true, r.message),
            _ => (false, String::new()),
        }
    }

    /// Go `errorResponse`: appends an error tool-response to the session and
    /// emits the corresponding events. The synthesised message is run
    /// through tool_response_transform like every other tool response.
    async fn error_response(&mut self, ctx: &Context, error_msg: &str) {
        let error_msg = self
            .apply_tool_response_transform(ctx, error_msg.to_string(), true)
            .await;
        self.last_error = error_msg.clone();
        if self.out_of_band {
            if !self.prompted {
                return;
            }
            self.start_out_of_band();
        }
        self.d.emitter.emit_tool_call_response(
            &self.tc.id,
            self.tool.clone(),
            Some(ToolCallResult::error(&error_msg)),
            &error_msg,
            self.agent(),
        );
        if self.out_of_band {
            return;
        }
        let m = ChatMessage {
            role: MessageRole::Tool,
            content: error_msg,
            tool_call_id: self.tc.id.clone(),
            is_error: true,
            created_at: session::now_rfc3339(),
            ..Default::default()
        };
        self.add_message(ctx, m, None).await;
    }

    /// Go `startOutOfBand`.
    pub(crate) fn start_out_of_band(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        self.d
            .emitter
            .emit_tool_call(self.tc.clone(), self.tool.clone(), self.agent());
    }

    /// Go `addMessage`: puts the call's result in the session. `res` is
    /// what the tool returned, for the hook that follows; `None` for a
    /// result the dispatcher made up. Under a journal, a result a hook
    /// follows is noted as recorded; any other waits for the outcome.
    async fn add_message(&self, ctx: &Context, msg: ChatMessage, res: Option<&ToolCallResult>) {
        let Some(j) = journal(ctx) else {
            self.add_message_now(ctx, msg).await;
            return;
        };
        let hook_follows = self.hook_follows.load(std::sync::atomic::Ordering::SeqCst);
        match res {
            Some(res) if hook_follows => {
                self.add_message_now(ctx, msg).await;
                // The hook is given the output, not the media with it.
                let for_hook = ToolCallResult {
                    output: res.output.clone(),
                    is_error: res.is_error,
                    meta: res.meta.clone(),
                    ..Default::default()
                };
                let r = j
                    .call_recorded(ctx, &self.tc.id, Some(for_hook), || {})
                    .await;
                self.note(r);
            }
            _ => self.deferred.lock().unwrap().push(msg),
        }
    }

    async fn add_message_now(&self, ctx: &Context, msg: ChatMessage) {
        let m = session::Message::agent(self.agent(), msg);
        self.d
            .emitter
            .add_message(ctx, self.sess, m, self.agent())
            .await;
        self.release_todo_order();
    }

    /// Go `callRuntime.gate`.
    pub(crate) fn gate(&self) -> Gate {
        Gate {
            sess: self.sess.clone(),
            agent: self.d.agent.clone(),
            emitter: self.d.emitter.clone(),
            resume: self.d.resume.clone(),
            hooks: self.d.hooks.clone(),
            permissions: self.d.permissions.clone(),
            approval: self.d.approval.clone(),
        }
    }
}

/// Go `runPermissionRequestHook`'s three-way return.
enum PermissionRequestHook {
    /// A definitive verdict (handled, or a cancellation).
    Handled(CallOutcome),
    /// No verdict; metadata for the confirmation prompt.
    Meta(Option<BTreeMap<String, String>>),
    /// No hook opinion.
    None,
}

/// Go `cmp.Or`.
/// Go `toolexec.CheckSkillContent`: the skill_content_guard verdict on
/// loaded skill content; no dispatcher means nothing to enforce.
pub(crate) async fn check_skill_content(
    ctx: &Context,
    hooks: Option<&Arc<dyn HookDispatcher>>,
    agent: &Agent,
    session_id: &str,
    content: ruagent_core::tools::SkillContent,
) -> Result<()> {
    if ctx.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let Some(hooks) = hooks else {
        return Ok(());
    };
    let result = hooks
        .dispatch(
            ctx,
            agent,
            hooks::EVENT_SKILL_CONTENT_GUARD,
            hooks::Input {
                session_id: session_id.into(),
                skill: Some(content),
                ..Default::default()
            },
        )
        .await;
    if ctx.is_cancelled() {
        return Err(Error::Cancelled);
    }
    match result {
        Some(r) if !r.allowed => Err(Error::Other(anyhow::anyhow!(
            "skill content rejected by policy"
        ))),
        _ => Ok(()),
    }
}

/// Go `commandGrantCoversCall` (shell_grant.go): whether a session allow
/// grant also covers every command the shell call would run.
fn command_grant_covers_call(
    tool_name: &str,
    allow_patterns: &[String],
    args: &HashMap<String, Value>,
) -> bool {
    command_allow_covers_call(tool_name, allow_patterns, Some(args))
}

fn or_first(a: &str, b: &str) -> String {
    if a.is_empty() {
        b.to_string()
    } else {
        a.to_string()
    }
}

/// Go compares `json.Marshal` output (sorted keys); serde_json here keeps
/// insertion order, so sort recursively for the comparison.
fn canonical(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).expect("string key"),
                        canonical(map.get(*k).expect("key just collected"))
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", parts.join(","))
        }
        other => other.to_string(),
    }
}

/// Go `chat.BuildToolResultMultiContent` + `chat.ToolDocumentPart`.
fn tool_result_parts(
    text: &str,
    documents: &[DocumentContent],
    images: &[ruagent_core::tools::MediaContent],
) -> Vec<MessagePart> {
    let mut parts = vec![MessagePart {
        kind: Some(MessagePartType::Text),
        text: text.to_string(),
        image_url: None,
        file: None,
        document: None,
    }];
    for doc in documents {
        if let Some(part) = tool_document_part(doc) {
            parts.push(part);
        }
    }
    for img in images {
        parts.push(MessagePart {
            kind: Some(MessagePartType::ImageUrl),
            text: String::new(),
            image_url: Some(MessageImageUrl {
                url: format!("data:{};base64,{}", img.mime_type, img.data),
                detail: Some(ImageUrlDetail::Auto),
            }),
            file: None,
            document: None,
        });
    }
    parts
}

/// Go `chat.ToolDocumentPart`: converts a tool-returned document payload
/// into a chat document part. Returns None when the payload is empty or
/// malformed.
fn tool_document_part(content: &DocumentContent) -> Option<MessagePart> {
    let mut doc = Document {
        name: if content.name.is_empty() {
            "document".into()
        } else {
            content.name.clone()
        },
        mime_type: content.mime_type.clone(),
        ..Default::default()
    };
    if !content.text.is_empty() {
        doc.size = content.text.len() as i64;
        doc.source = DocumentSource {
            inline_text: content.text.clone(),
            ..Default::default()
        };
        if doc.mime_type.is_empty() {
            doc.mime_type = "text/plain".into();
        }
    } else if !content.data.is_empty() {
        let data = match decode_base64_bounded(&content.data, MAX_INLINE_BINARY_SIZE) {
            Ok(d) => d,
            Err(e @ Base64BoundedError::TooLarge) => {
                tracing::warn!(
                    name = %content.name,
                    mime = %content.mime_type,
                    limit = MAX_INLINE_BINARY_SIZE,
                    error = %e,
                    "Dropping tool document with oversized base64 payload"
                );
                return None;
            }
            Err(e) => {
                tracing::warn!(
                    name = %content.name,
                    mime = %content.mime_type,
                    error = %e,
                    "Dropping tool document with invalid base64 payload"
                );
                return None;
            }
        };
        doc.size = data.len() as i64;
        doc.source = DocumentSource {
            inline_data: data.clone(),
            ..Default::default()
        };
        if doc.mime_type.is_empty() {
            doc.mime_type = detect_mime_type_by_content(&data);
        }
    } else {
        return None;
    }
    Some(MessagePart {
        kind: Some(MessagePartType::Document),
        text: String::new(),
        image_url: None,
        file: None,
        document: Some(doc),
    })
}

/// Go `resumeVerdict`: applies the session side effects of approving
/// variants and returns `(approved, approval source)`.
pub fn resume_verdict(
    sess: &SharedSession,
    req: &ResumeRequest,
    tool_name: &str,
) -> (bool, &'static str) {
    let mut s = sess.write().unwrap();
    match req.kind {
        ResumeType::Approve => (true, APPROVAL_SOURCE_USER_APPROVED),
        ResumeType::ApproveBalanced => {
            s.set_safety_policy(SafetyPolicy::Balanced);
            (true, APPROVAL_SOURCE_USER_APPROVED_BALANCED)
        }
        ResumeType::ApproveAutonomous => {
            s.set_safety_policy(SafetyPolicy::Autonomous);
            (true, APPROVAL_SOURCE_USER_APPROVED_AUTONOMOUS)
        }
        ResumeType::ApproveTool => {
            let t = if req.tool_name.is_empty() {
                tool_name
            } else {
                &req.tool_name
            };
            s.append_permission_allow(t);
            (true, APPROVAL_SOURCE_USER_APPROVED_TOOL)
        }
        ResumeType::Reject => (false, APPROVAL_SOURCE_USER_REJECTED),
    }
}

/// Go `callRuntime`: the [`ToolRuntime`] handed to tool handlers. It carries
/// only per-call state; every method takes ctx from the caller, so handles
/// held by background work stay valid after the tool call returns.
pub struct CallRuntime<'a> {
    c: &'a Call<'a>,
}

#[async_trait]
impl ToolRuntime for CallRuntime<'_> {
    async fn emit_output(&self, ctx: &Context, output: &str) {
        let output = self
            .c
            .apply_tool_response_transform(ctx, output.to_string(), false)
            .await;
        self.c.d.emitter.emit_tool_call_output(
            &self.c.tc.id,
            self.c.tool.clone(),
            &output,
            self.c.agent(),
        );
    }
    /// Go `callRuntime.Recall`.
    async fn recall(&self, ctx: &Context, message: &str) -> Result<()> {
        match &self.c.d.recall {
            Some(recall) => recall(ctx, message),
            None => Err(Error::RecallNotSupported),
        }
    }
    /// Go `callRuntime.ConfirmAndRun`: gates an action the running tool has
    /// to perform on the user's machine behind the same approval pipeline as
    /// a real tool call. See [`Gate`].
    async fn confirm_and_run(
        &self,
        ctx: &Context,
        run: ruagent_core::tools::ConfirmedRun,
        exec: ruagent_core::tools::ConfirmedExec,
    ) -> Result<String> {
        self.c.gate().confirm_and_run(ctx, run, exec).await
    }
    /// Go `callRuntime.CheckSkillContent` → `toolexec.CheckSkillContent`:
    /// skill content (and its embedded commands) must pass the
    /// skill_content_guard hooks before it is used.
    async fn check_skill_content(
        &self,
        ctx: &Context,
        content: ruagent_core::tools::SkillContent,
    ) -> Result<()> {
        if ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let sid = self.c.sess.read().unwrap().id.clone();
        check_skill_content(ctx, self.c.d.hooks.as_ref(), &self.c.d.agent, &sid, content).await
    }
    /// Go `callRuntime.RunTool`.
    async fn run_tool(&self, ctx: &Context, tc: ToolCall, tool: Tool) -> Result<ToolCallResult> {
        self.c.run_nested_tool(ctx, tc, tool).await
    }
    fn supports_tool_runner(&self) -> bool {
        true
    }
    fn supports(&self, capability: Capability) -> bool {
        match capability {
            Capability::Output => true,
            Capability::Recall => self.c.d.recall.is_some(),
            Capability::TodoLists => self.c.d.todo_lists.is_some(),
        }
    }
    fn todo_lists(&self) -> Option<&dyn ConversationLists> {
        self.c
            .d
            .todo_lists
            .as_ref()
            .map(|_| self as &dyn ConversationLists)
    }
    /// Go `callRuntime.AppendThought`.
    fn scratchpad(&self) -> Option<&dyn ScratchpadAppender> {
        self.c.d.append_thought.as_deref()
    }
    /// Go treats every runtime but `NopRuntime` as conversation-scoped.
    fn scratchpad_scoped(&self) -> bool {
        true
    }
}

/// Go `callRuntime.UpdateTodoList` / `ReadTodoList`: the dispatcher's lists,
/// taken in batch order.
#[async_trait]
impl ConversationLists for CallRuntime<'_> {
    async fn update_todo_list(
        &self,
        ctx: &Context,
        owner: &(dyn Any + Send + Sync),
        update: ListUpdate<'_>,
    ) -> Result<List> {
        let lists = self
            .c
            .d
            .todo_lists
            .as_ref()
            .ok_or_else(todo_lists_unavailable)?;
        self.c.hold_todo_order().await;
        lists.update_todo_list(ctx, owner, update).await
    }
    async fn read_todo_list(&self, ctx: &Context, owner: &(dyn Any + Send + Sync)) -> Result<List> {
        let lists = self
            .c
            .d
            .todo_lists
            .as_ref()
            .ok_or_else(todo_lists_unavailable)?;
        self.c.hold_todo_order().await;
        lists.read_todo_list(ctx, owner).await
    }
}

fn todo_lists_unavailable() -> Error {
    Error::Other(anyhow::anyhow!("todo lists unavailable in this runtime"))
}

#[cfg(test)]
mod approval_tests;
#[cfg(test)]
mod confirm_tests;
#[cfg(test)]
mod dispatcher_tests;
#[cfg(test)]
mod harness;
#[cfg(test)]
mod phases_more_tests;
#[cfg(test)]
mod phases_tests;
#[cfg(test)]
mod redaction_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod todo_order_tests;
