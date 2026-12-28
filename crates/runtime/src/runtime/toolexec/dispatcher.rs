//! Port of docker-agent `pkg/runtime/toolexec/dispatcher.go` (+ `approval.go`).
//!
//! Ported: batch processing (client calls first, concurrent calls, batch
//! cancellation), unknown-tool / missing-handler errors, the approval
//! pipeline (permission rules + safety mode, the embedder's [`Approval`],
//! pre_tool_use / permission_request hooks, legacy read-only fast path,
//! the user confirmation over the resume channel), resume verdicts, tool
//! invocation, error translation, result recording and post_tool_use.
//!
//! Deferred (need crates not yet wired): run journal (durable runtime),
//! tool_input_transform / tool_guard / preempt-yolo hook lanes,
//! tool_response_transform, todo ordering, nested `RunTool`,
//! `ConfirmAndRun`, OpenTelemetry spans.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;
use futures::future::join_all;
use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_core::tools::{Capability, Tool, ToolCall, ToolCallResult, ToolRuntime};
use ruagent_core::{Context, Error, Result};
use ruagent_support::safety::{self, Label};
use serde_json::{Map, Value};
use tokio::sync::{mpsc, Mutex};

use super::permissions::*;
use crate::agent::Agent;
use crate::runtime::event::Event;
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
/// tool-call ID.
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

    /// Go `armResume`: drops a stale queued decision.
    pub fn arm(&self) {
        if let Ok(mut rx) = self.rx.try_lock() {
            while rx.try_recv().is_ok() {}
        }
    }

    pub(crate) async fn lock(&self) -> tokio::sync::MutexGuard<'_, mpsc::Receiver<ResumeRequest>> {
        self.rx.lock().await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BatchCause {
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
}

/// Go `deferredToClient`.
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
            let tool = by_name.get(tc.function.name.as_str()).copied();
            let batch = &batch;
            let cause = &cause;
            let tc = tc.clone();
            async move {
                let mut c = Call {
                    d: self,
                    sess,
                    available: tool.is_some(),
                    tool: tool.cloned().unwrap_or_else(|| Tool {
                        name: tc.function.name.clone(),
                        ..Default::default()
                    }),
                    tc,
                    label: None,
                    cause,
                };
                let out = c.process(batch).await;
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
        let is_client = |tc: &&ToolCall| {
            by_name
                .get(tc.function.name.as_str())
                .is_some_and(|t| deferred_to_client(t))
        };
        let client: Vec<_> = calls.iter().filter(is_client).collect();
        let server: Vec<_> = calls.iter().filter(|c| !is_client(c)).collect();
        let mut outcomes = join_all(client.into_iter().map(run)).await;
        outcomes.extend(join_all(server.into_iter().map(run)).await);
        outcomes
            .into_iter()
            .find(|o| o.stop_run)
            .map_or((false, String::new()), |o| (true, o.stop_message))
    }
}

struct Call<'a> {
    d: &'a Dispatcher,
    sess: &'a SharedSession,
    tc: ToolCall,
    tool: Tool,
    available: bool,
    label: Option<Label>,
    cause: &'a StdMutex<Option<BatchCause>>,
}

enum Exec {
    Client,
    Runtime(Arc<dyn RuntimeToolHandler>),
    Toolset,
}

impl Call<'_> {
    fn agent(&self) -> &str {
        self.d.agent.name()
    }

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

    fn checkers(&self) -> Vec<NamedChecker> {
        let mut out = Vec::new();
        if let Some(p) = self.sess.read().unwrap().permissions.clone() {
            out.push(NamedChecker {
                checker: Arc::new(SimpleChecker(p)),
                source: SESSION_PERMISSIONS_SOURCE.into(),
                tier: Tier::Session,
            });
        }
        out.extend(self.d.permissions.iter().cloned());
        out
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

    async fn decision(&mut self, ctx: &Context) -> (PermissionDecision, bool) {
        let d = self.permission_decision();
        let d = match &self.d.approval {
            Some(a) => {
                a.decide(
                    ctx,
                    ApprovalRequest {
                        session: self.sess,
                        tool: &self.tool,
                        call: &self.tc,
                        decision: d,
                    },
                )
                .await
            }
            None => d,
        };
        (d, ctx.is_cancelled())
    }

    fn hooks_input(&self) -> hooks::Input {
        hooks::Input {
            session_id: self.sess.read().unwrap().id.clone(),
            agent_name: self.agent().into(),
            tool_name: self.tc.function.name.clone(),
            tool_use_id: self.tc.id.clone(),
            tool_input: serde_json::from_str(&self.tc.function.arguments).ok(),
            safety_policy: self.policy().as_str().into(),
            ..Default::default()
        }
    }

    async fn dispatch_hook(
        &self,
        ctx: &Context,
        event: &str,
        input: hooks::Input,
    ) -> Option<hooks::HookResult> {
        let h = self.d.hooks.as_ref()?;
        h.dispatch(ctx, &self.d.agent, event, input).await
    }

    async fn notify_approval(&self, ctx: &Context, decision: &str, source: &str) {
        tracing::debug!(tool = %self.tc.function.name, decision, source, "tool approval decision");
        if self.d.hooks.is_none() {
            return;
        }
        let input = hooks::Input {
            decision: decision.into(),
            decision_source: source.into(),
            ..self.hooks_input()
        };
        self.dispatch_hook(ctx, hooks::EVENT_ON_TOOL_APPROVAL_DECISION, input)
            .await;
    }

    fn cancellation_message(&self) -> &'static str {
        match *self.cause.lock().unwrap() {
            Some(BatchCause::CanceledByUser) => "The tool call was canceled because another tool call in the same batch was canceled by the user.",
            Some(BatchCause::StoppedByHook) => "The tool call was skipped because a post_tool_use hook signalled run termination.",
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

    async fn canceled(&self, ctx: &Context) -> CallOutcome {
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
        self.approve_and_run(ctx, &exec).await
    }

    /// Go `approveAndRun`: rules/mode → embedder → hooks → read-only → user.
    async fn approve_and_run(&mut self, ctx: &Context, exec: &Exec) -> CallOutcome {
        let (decision, canceled) = self.decision(ctx).await;
        if canceled {
            return self.canceled(ctx).await;
        }
        match decision.outcome {
            PermissionOutcome::Allow => {
                if self.tool.delegation
                    && decision.reason == PermissionReason::Mode
                    && self.policy() == SafetyPolicy::Balanced
                {
                    if let Some(o) = self.consult_pre_tool_use(ctx, exec).await {
                        return o;
                    }
                }
                self.notify_approval(ctx, "allow", &allow_source_for_decision(&decision))
                    .await;
                return self.run_tool(ctx, exec).await;
            }
            PermissionOutcome::Deny => {
                self.notify_approval(ctx, "deny", &deny_source_for_decision(&decision))
                    .await;
                let msg = deny_error_message(&decision, &self.tc.function.name);
                self.error_response(ctx, &msg).await;
                return CallOutcome::default();
            }
            PermissionOutcome::Ask if decision.reason == PermissionReason::Checker => {
                return self.ask_user(ctx, exec).await;
            }
            PermissionOutcome::Ask => {}
        }
        if let Some(o) = self.consult_pre_tool_use(ctx, exec).await {
            return o;
        }
        let label = self.safety_label();
        if decision.reason == PermissionReason::Mode
            && legacy_read_only_auto_approve(self.policy(), &label)
        {
            self.notify_approval(ctx, "allow", APPROVAL_SOURCE_READ_ONLY_HINT)
                .await;
            return self.run_tool(ctx, exec).await;
        }
        self.ask_user(ctx, exec).await
    }

    /// Go `consultPreToolUseHook`.
    async fn consult_pre_tool_use(&mut self, ctx: &Context, exec: &Exec) -> Option<CallOutcome> {
        let result = self
            .dispatch_hook(ctx, hooks::EVENT_PRE_TOOL_USE, self.hooks_input())
            .await;
        if ctx.is_cancelled() {
            return Some(self.canceled(ctx).await);
        }
        let result = result?;
        if let Some(m) = &result.modified_input {
            self.tc.function.arguments = Value::Object(m.clone()).to_string();
            self.label = None;
        }
        if !result.allowed {
            let msg = if result.message.is_empty() {
                &result.decision_reason
            } else {
                &result.message
            };
            self.block_tool_hook(ctx, msg).await;
            return Some(CallOutcome::default());
        }
        match result.decision {
            Decision::Allow => {
                self.notify_approval(ctx, "allow", APPROVAL_SOURCE_PRE_TOOL_USE_HOOK_ALLOW)
                    .await;
                Some(self.run_tool(ctx, exec).await)
            }
            Decision::Ask => Some(self.ask_user(ctx, exec).await),
            _ => None,
        }
    }

    async fn block_tool_hook(&self, ctx: &Context, message: &str) {
        self.notify_approval(ctx, "deny", APPROVAL_SOURCE_PRE_TOOL_USE_HOOK_DENY)
            .await;
        self.d.emitter.emit(Event::hook_blocked(
            self.tc.clone(),
            self.tool.clone(),
            message,
            self.agent(),
        ));
        let msg = if message.is_empty() {
            "Tool call blocked by a pre_tool_use hook.".to_string()
        } else {
            format!("Tool call blocked by a pre_tool_use hook: {message}")
        };
        self.error_response(ctx, &msg).await;
    }

    /// Go `askUser`.
    async fn ask_user(&mut self, ctx: &Context, exec: &Exec) -> CallOutcome {
        if let Some(a) = self.d.approval.clone() {
            let d = self.permission_decision();
            let answer = a
                .answer(
                    ctx,
                    ApprovalRequest {
                        session: self.sess,
                        tool: &self.tool,
                        call: &self.tc,
                        decision: d,
                    },
                )
                .await;
            if ctx.is_cancelled() {
                return self.canceled(ctx).await;
            }
            if let Some(ans) = answer {
                if ans.outcome == PermissionOutcome::Allow {
                    self.notify_approval(ctx, "allow", &allow_source_for_decision(&ans))
                        .await;
                    return self.run_tool(ctx, exec).await;
                }
                self.notify_approval(ctx, "deny", &deny_source_for_decision(&ans))
                    .await;
                let msg = deny_error_message(&ans, &self.tc.function.name);
                self.error_response(ctx, &msg).await;
                return CallOutcome::default();
            }
        }

        // permission_request may short-circuit the prompt.
        if self.d.hooks.is_some() {
            let r = self
                .dispatch_hook(ctx, hooks::EVENT_PERMISSION_REQUEST, self.hooks_input())
                .await;
            if ctx.is_cancelled() {
                return self.canceled(ctx).await;
            }
            if let Some(r) = r {
                if !r.allowed {
                    self.block_tool_hook(ctx, &r.message).await;
                    return CallOutcome::default();
                }
                if r.permission_allowed {
                    self.notify_approval(ctx, "allow", "permission_request_hook_allow")
                        .await;
                    return self.run_tool(ctx, exec).await;
                }
            }
        }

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

        let mut rx = tokio::select! {
            g = self.d.resume.lock() => g,
            _ = ctx.cancelled() => {
                self.notify_approval(ctx, "canceled", APPROVAL_SOURCE_CONTEXT_CANCELED).await;
                return self.canceled(ctx).await;
            }
        };
        // A grant or denial may have landed while queued behind another prompt.
        let (decision, canceled) = self.decision(ctx).await;
        if canceled {
            drop(rx);
            return self.canceled(ctx).await;
        }
        if decision.reason == PermissionReason::Checker
            || decision.reason == PermissionReason::Approver
        {
            match decision.outcome {
                PermissionOutcome::Deny => {
                    drop(rx);
                    self.notify_approval(ctx, "deny", &deny_source_for_decision(&decision))
                        .await;
                    let msg = deny_error_message(&decision, &self.tc.function.name);
                    self.error_response(ctx, &msg).await;
                    return CallOutcome::default();
                }
                PermissionOutcome::Allow => {
                    drop(rx);
                    self.notify_approval(ctx, "allow", &allow_source_for_decision(&decision))
                        .await;
                    return self.run_tool(ctx, exec).await;
                }
                PermissionOutcome::Ask => {}
            }
        } else if decision.outcome != PermissionOutcome::Ask {
            drop(rx);
            if decision.outcome == PermissionOutcome::Deny {
                let msg = deny_error_message(&decision, &self.tc.function.name);
                self.error_response(ctx, &msg).await;
                return CallOutcome::default();
            }
            return self.run_tool(ctx, exec).await;
        }

        // Go PrepareConfirmation = armResume: drop stale decisions.
        while rx.try_recv().is_ok() {}
        self.d.emitter.emit(Event::tool_call_confirmation(
            self.tc.clone(),
            self.tool.clone(),
            self.agent(),
        ));
        if self.d.hooks.is_some() {
            let input = hooks::Input {
                reason: "tool confirmation".into(),
                ..self.hooks_input()
            };
            self.dispatch_hook(ctx, hooks::EVENT_ON_USER_INPUT, input)
                .await;
        }
        let req = tokio::select! {
            r = rx.recv() => r,
            _ = ctx.cancelled() => None,
        };
        drop(rx);
        match req {
            Some(req) if !ctx.is_cancelled() => self.handle_resume(ctx, req, exec).await,
            _ => {
                self.notify_approval(ctx, "canceled", APPROVAL_SOURCE_CONTEXT_CANCELED)
                    .await;
                self.canceled(ctx).await
            }
        }
    }

    /// Go `handleResume` + `resumeVerdict`.
    async fn handle_resume(
        &mut self,
        ctx: &Context,
        req: ResumeRequest,
        exec: &Exec,
    ) -> CallOutcome {
        let (approved, source) = resume_verdict(self.sess, &req, &self.tc.function.name);
        if approved {
            self.notify_approval(ctx, "allow", source).await;
            return self.run_tool(ctx, exec).await;
        }
        self.notify_approval(ctx, "deny", source).await;
        let mut msg = "The user rejected the tool call.".to_string();
        let reason = req.reason.trim();
        if !reason.is_empty() {
            msg.push_str(" Reason: ");
            msg.push_str(reason);
        }
        self.error_response(ctx, &msg).await;
        CallOutcome::default()
    }

    async fn run_tool(&mut self, ctx: &Context, exec: &Exec) -> CallOutcome {
        match exec {
            Exec::Client => {
                self.d.emitter.emit(Event::tool_call(
                    self.tc.clone(),
                    self.tool.clone(),
                    self.agent(),
                ));
                CallOutcome::default()
            }
            Exec::Runtime(_) => {
                self.invoke(ctx, exec).await;
                CallOutcome::default()
            }
            Exec::Toolset => {
                let res = self.invoke(ctx, exec).await;
                let (stop, msg) = self.post_hook(ctx, &res).await;
                CallOutcome {
                    stop_run: stop,
                    stop_message: msg,
                    ..Default::default()
                }
            }
        }
    }

    /// Go `invoke`: ToolCall event, run, translate errors, response event,
    /// record the result.
    async fn invoke(&self, ctx: &Context, exec: &Exec) -> ToolCallResult {
        self.d.emitter.emit(Event::tool_call(
            self.tc.clone(),
            self.tool.clone(),
            self.agent(),
        ));
        let rt = CallRuntime {
            emitter: self.d.emitter.clone(),
            tc_id: self.tc.id.clone(),
            tool: self.tool.clone(),
            agent: self.agent().into(),
        };
        let res = match exec {
            Exec::Runtime(h) => h.call(ctx, self.sess, &self.tc, &rt).await,
            Exec::Toolset => match &self.tool.handler {
                Some(h) => h.call(ctx, &self.tc, &rt).await,
                None => Err(Error::Tool {
                    name: self.tool.name.clone(),
                    message: "no handler".into(),
                }),
            },
            Exec::Client => unreachable!("client calls are not invoked"),
        };
        let res = match res {
            Ok(r) => r,
            Err(e) => self.translate_error(ctx, e),
        };
        self.d.emitter.emit(Event::tool_call_response(
            &self.tc.id,
            self.tool.clone(),
            Some(res.clone()),
            &res.output,
            self.agent(),
        ));
        self.record_tool_response(ctx, &res).await;
        res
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

    async fn record_tool_response(&self, ctx: &Context, res: &ToolCallResult) {
        let content = if res.output.trim().is_empty() {
            "(no output)".to_string()
        } else {
            res.output.clone()
        };
        let msg = ChatMessage {
            role: MessageRole::Tool,
            content,
            tool_call_id: self.tc.id.clone(),
            is_error: res.is_error,
            created_at: session::now_rfc3339(),
            ..Default::default()
        };
        self.add_message(ctx, msg).await;
    }

    async fn post_hook(&self, ctx: &Context, res: &ToolCallResult) -> (bool, String) {
        let input = hooks::Input {
            tool_response: res.output.clone(),
            tool_error: res.is_error,
            ..self.hooks_input()
        };
        match self
            .dispatch_hook(ctx, hooks::EVENT_POST_TOOL_USE, input)
            .await
        {
            Some(r) if !r.allowed => (true, r.message),
            _ => (false, String::new()),
        }
    }

    /// Go `errorResponse`.
    async fn error_response(&self, ctx: &Context, msg: &str) {
        self.d.emitter.emit(Event::tool_call_response(
            &self.tc.id,
            self.tool.clone(),
            Some(ToolCallResult::error(msg)),
            msg,
            self.agent(),
        ));
        let m = ChatMessage {
            role: MessageRole::Tool,
            content: msg.into(),
            tool_call_id: self.tc.id.clone(),
            is_error: true,
            created_at: session::now_rfc3339(),
            ..Default::default()
        };
        self.add_message(ctx, m).await;
    }

    async fn add_message(&self, ctx: &Context, msg: ChatMessage) {
        let m = session::Message::agent(self.agent(), msg);
        self.d
            .emitter
            .add_message(ctx, self.sess, m, self.agent())
            .await;
    }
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

/// Go `callRuntime`: the [`ToolRuntime`] handed to tool handlers.
pub struct CallRuntime {
    emitter: Arc<dyn Emitter>,
    tc_id: String,
    tool: Tool,
    agent: String,
}

#[async_trait]
impl ToolRuntime for CallRuntime {
    async fn emit_output(&self, _ctx: &Context, output: &str) {
        self.emitter.emit(Event::ToolCallOutput {
            ctx: crate::runtime::event::AgentContext::new(&self.agent),
            tool_call_id: self.tc_id.clone(),
            tool_definition: self.tool.clone(),
            output: output.into(),
        });
    }
    fn supports(&self, capability: Capability) -> bool {
        capability == Capability::Output
    }
}

#[cfg(test)]
mod tests;
