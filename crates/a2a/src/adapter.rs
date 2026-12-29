//! Port of Go `pkg/a2a/adapter.go`: the docker-agent → A2A adapter.
//!
//! Go file → Rust mapping:
//! - `newDockerAgentAdapter` → [`DockerAgentAdapter::new`]
//! - `runDockerAgent` → [`DockerAgentAdapter::run_docker_agent`]
//! - `resumePausedRun` → [`DockerAgentAdapter::resume_paused_run`]
//! - `pumpEvents` → [`DockerAgentAdapter::pump_events`]
//! - `contentToMessage` → [`crate::ctx::join_text_parts`] (ctx.rs)
//! - `bindToInvocation` → [`InvocationBind`]
//! - `inputRequiredEvent` (approval.go) → [`input_required_event`]
//!
//! # Deviations from Go
//!
//! - **No ADK layer**: Go's adapter yields `*adksession.Event` values that
//!   `adka2a.Executor` converts to A2A events (SubmittedTask → WORKING →
//!   legacy artifact updates → partial reset → COMPLETED/FAILED/
//!   INPUT_REQUIRED). This port emits the A2A [`StreamResponse`] lifecycle
//!   directly from the adapter, reproducing the adka2a wire sequence:
//!   - per `AgentChoice` chunk: artifact update on an ephemeral *partial*
//!     artifact id, `append=false`, parts=[text(chunk)], `adk_partial=true`
//!     metadata on event + artifact + part (Go `newLegacyPartialArtifactUpdate`);
//!   - final text (StreamStopped / pre-park flush / channel close): artifact
//!     update on a separate *response* artifact id, `adk_partial=false` on
//!     the event only (Go `newLegacyArtifactUpdate`);
//!   - before every terminal status: a reset update on the partial artifact
//!     (empty DataPart, `last_chunk=true`, `adk_partial=true`) when partials
//!     were emitted (Go `legacyArtifactMaker.makeFinalUpdate` +
//!     `writeFinalTaskStatus`);
//!   - run-phase errors: FAILED status whose message text is
//!     `agent run failed: {cause}` with `adk_is_error_message=true` part
//!     metadata (Go `toTaskFailedUpdateEvent` + `process` wrapping), then an
//!     `Err` item carrying the bare cause (Go's `yield(nil, err)`).
//! - **Invocation meta on wire events**: adka2a stamps WORKING/COMPLETED and
//!   artifact events with `adk_app_name`/`adk_user_id`/`adk_session_id`
//!   (plus `adk_author`/`adk_invocation_id` per event; metadata.go). The
//!   port emits the lifecycle markers only (`adk_partial`,
//!   `adk_is_error_message`, `adk_type`, `adk_is_long_running`); the
//!   invocation meta has no runner-side counterpart and is omitted.
//!   Consumers that match parts (e.g. [`crate::approval::annotate_approval_parts`])
//!   read part-level metadata only.
//! - **HandleInputRequired** (adka2a executor.go:201, re-prompt when a reply
//!   to an INPUT_REQUIRED task answers none of the pending calls) is not
//!   ported here: the answered-reply path goes through
//!   [`crate::executor_wrapper::ExecutorWrapper::take_resume`]; the
//!   unanswered case lands with the server slice (it needs the task store's
//!   stored-task status message).
//! - **Cancellation finalizes COMPLETED**: Go's `pumpEvents` returns false on
//!   `ctx.Done()`/`Ended()` and `adka2a.process` then emits the COMPLETED
//!   status (no final-text flush); this port mirrors that literal behaviour.
//! - **Team construction**: Go builds the team from YAML
//!   (`teamloader.Load`); the Rust tests build [`Team`] manually because
//!   `teamloader::load` is not ported yet (seam: [`crate::seam::TeamSource`],
//!   qw-a1). Constructor semantics (`AgentOrDefault`, description fallback
//!   `cmp.Or(desc, "Agent "+name)`) are identical.
//! - **Not-found errors**: Go matches `session.ErrNotFound` with
//!   `errors.Is`; the Rust stores report it as a message-carrying
//!   `CoreError::Other`, matched by [`ruagent_runtime::session::store::is_not_found`]
//!   (the same text check [`crate::seam::is_session_not_found`] performs for
//!   anyhow-wrapped errors).
//! - **Tracing**: Go decorates spans (invoke_agent attrs, resume span links,
//!   `spanCtx`); Rust correlation goes through the tracing subscriber, so
//!   those annotations have no counterpart (same convention as
//!   [`crate::approval`]).
//! - **`InvocationBind`**: Go uses `context.AfterFunc`; CancellationToken has
//!   no AfterFunc, so the bind is a watcher task over
//!   `invocation.cancelled()` + a detach token. `stop()` returns false when
//!   the invocation already ended (the watcher can only have fired in that
//!   case), matching Go's `AfterFunc` stop bool at the call site
//!   (`!stop()` → do not park).
//! - **Session limits on resume**: Go applies functional options
//!   (`session.WithMaxIterations(...)(sess)`); Rust assigns the public
//!   `Session` fields directly (same values from the same getters).
//! - **Compaction**: the runtime is built with session compaction disabled
//!   (the contract-test harness setting); Go's `runtime.New` enables it.
//!   Mock-model adapter tests never trigger compaction.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use ruagent_core::tools::ToolCall;
use ruagent_core::Context;
use ruagent_runtime::agent::Agent;
use ruagent_runtime::runtime::local::LocalRuntime;
use ruagent_runtime::runtime::{Event, ResumeType, Runtime};
use ruagent_runtime::session::store::{self as session_store, Store};
use ruagent_runtime::session::{Message as SessionMessage, SafetyPolicy, Session, SharedSession};
use ruagent_runtime::team::Team;
use ruagent_runtime::toolapproval;
use ruagent_teamloader::servesafety::{self, Resolved};
use ruagent_tools::permissions::scoped_permission_pattern;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::approval::{
    resume_decision, ApprovalHookPoint, ApprovalRegistry, PausedRun, ResumeTicket,
};
use crate::ctx::join_text_parts;
use crate::error::{A2aError, ErrorKind};
use crate::executor_wrapper::{AgentExecutor, Emit, Execution, ExecutorContext};
use crate::types::{
    new_artifact_id, ArtifactId, Message, MessageRole, Part, SendMessageResult, StreamResponse,
    Task, TaskArtifactUpdateEvent, TaskInfo, TaskState, TaskStatusUpdateEvent,
};

/// Go `bindToInvocation`: cancels the run token when the invocation ends,
/// unless detached first (module doc).
struct InvocationBind {
    invocation: CancellationToken,
    detach: CancellationToken,
    #[allow(dead_code)]
    handle: tokio::task::JoinHandle<()>,
}

impl InvocationBind {
    fn spawn(invocation: &CancellationToken, run: CancellationToken) -> Self {
        let detach = CancellationToken::new();
        let invocation_task = invocation.clone();
        let detach_task = detach.clone();
        let handle = tokio::spawn(async move {
            // A detach that happened first must win even when the
            // invocation ended before this task was polled (Go's AfterFunc
            // never fires once stopped).
            tokio::select! {
                biased;
                _ = detach_task.cancelled() => {}
                _ = invocation_task.cancelled() => {
                    run.cancel();
                }
            }
        });
        Self {
            invocation: invocation.clone(),
            detach,
            handle,
        }
    }

    /// Go `stop()`: detach the binding. Returns false when the invocation
    /// already ended, so the caller must not park.
    fn stop(&self) -> bool {
        self.detach.cancel();
        !self.invocation.is_cancelled()
    }
}

/// Go `newDockerAgentAdapter`: binds a team + agent name to the session
/// store, server safety policy, workspace and approval registry.
pub struct DockerAgentAdapter {
    team: Arc<Team>,
    agent: Arc<Agent>,
    agent_name: String,
    description: String,
    store: Arc<dyn Store>,
    safety: Resolved,
    working_dir: String,
    reg: ApprovalRegistry,
}

impl DockerAgentAdapter {
    /// Go `newDockerAgentAdapter` constructor half: agent resolution +
    /// description fallback. The returned value implements
    /// [`AgentExecutor`]; Go wraps it in `agent.New` (ADK), which has no
    /// Rust counterpart.
    #[allow(clippy::result_large_err)]
    pub fn new(
        team: Arc<Team>,
        agent_name: &str,
        store: Arc<dyn Store>,
        safety: Resolved,
        working_dir: &str,
        reg: ApprovalRegistry,
    ) -> Result<Self, A2aError> {
        let agent = team.agent_or_default(agent_name).map_err(|e| {
            A2aError::new(
                ErrorKind::InternalError,
                format!("failed to get agent {agent_name}: {e}"),
            )
        })?;
        let resolved_name = agent.name().to_string();
        // Go: cmp.Or(a.Description(), "Agent "+agentName).
        let description = if agent.description().is_empty() {
            format!("Agent {resolved_name}")
        } else {
            agent.description().to_string()
        };
        Ok(DockerAgentAdapter {
            team,
            agent,
            agent_name: resolved_name,
            description,
            store,
            safety,
            working_dir: working_dir.to_string(),
            reg,
        })
    }

    /// Go `adapter.Name()` (the ADK agent name = resolved agent name).
    pub fn agent_name(&self) -> &str {
        &self.agent_name
    }

    /// Go `adapter.Description()`.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Go `runDockerAgent` minus the adka2a preamble: session lookup or
    /// creation, runtime construction, run context + invocation binding,
    /// registry tracking, then [`Self::pump_events`].
    async fn run_docker_agent(&self, run: Execution<'_>, emit: &mut Emit<'_>) {
        let info = run.exec_ctx.task_info();
        // Go adapter.go:73-79: user content → message; the A2A context ID
        // doubles as the docker-agent session ID.
        let message = run
            .exec_ctx
            .message
            .as_ref()
            .map(|m| join_text_parts(m))
            .unwrap_or_default();
        let session_id = run.exec_ctx.context_id.clone();

        // Go adapter.go:88-130: resume an A2A session, or create one.
        let shared: SharedSession = match self.store.get_session_by_origin(&session_id, "a2a").await
        {
            Ok(existing) => {
                let mut sess = existing;
                // Reapply agent configuration; tool/history limits are
                // not persisted.
                sess.max_iterations = self.agent.max_iterations();
                sess.max_consecutive_tool_calls = self.agent.max_consecutive_tool_calls();
                sess.max_old_tool_call_tokens = self.agent.max_old_tool_call_tokens();
                sess.max_tool_result_tokens = self.agent.max_tool_result_tokens();
                sess.add_message(SessionMessage::user(message));
                sess.set_safety_policy(servesafety::resume_ceiling(
                    sess.get_safety_policy(),
                    self.safety.policy,
                ));
                sess.non_interactive = true;
                sess.tool_approval = self.reg.tool_approval();
                sess.shared()
            }
            Err(err) if !session_store::is_not_found(&err) => {
                self.fail(emit, &info, &None, &format!("look up A2A session: {err}"));
                return;
            }
            Err(_) => match self.store.get_session(&session_id).await {
                Ok(_) => {
                    // The ID exists but not as an A2A session: another
                    // surface owns it.
                    self.fail(emit, &info, &None, "context ID is not available");
                    return;
                }
                Err(err) if !session_store::is_not_found(&err) => {
                    self.fail(emit, &info, &None, &format!("check A2A context ID: {err}"));
                    return;
                }
                Err(_) => {
                    let mut sess = Session::new()
                        .with_id(&session_id)
                        .with_origin("a2a")
                        .with_user_message(&message)
                        .with_max_iterations(self.agent.max_iterations())
                        .with_max_consecutive_tool_calls(self.agent.max_consecutive_tool_calls())
                        .with_max_old_tool_call_tokens(self.agent.max_old_tool_call_tokens())
                        .with_max_tool_result_tokens(self.agent.max_tool_result_tokens())
                        .with_non_interactive(true)
                        .with_tool_approval(self.reg.tool_approval())
                        .with_working_dir(&self.working_dir);
                    // Go: session.WithSafetyPolicy sets the policy field
                    // and syncs ToolsApproved (session.go:1793).
                    sess.safety_policy = self.safety.policy;
                    sess.tools_approved = self.safety.policy == SafetyPolicy::Autonomous;
                    // Go: sess.SetTitle("A2A Session " + sessionID).
                    sess.set_title(&format!("A2A Session {session_id}"));
                    sess.shared()
                }
            },
        };

        // Go adapter.go:132-149: runtime.New (modelsdev fallback and tracer
        // have no Rust builder counterpart; the model store stays unset —
        // tests pin the model on the agent).
        let built = LocalRuntime::builder((*self.team).clone())
            .with_current_agent(self.agent_name.clone())
            .with_session_store(self.store.clone())
            .with_session_compaction(false)
            .build();
        let rt: Arc<dyn Runtime> = match built {
            Ok(rt) => Arc::new(rt),
            Err(e) => {
                self.fail(
                    emit,
                    &info,
                    &None,
                    &format!("failed to create runtime: {e}"),
                );
                return;
            }
        };

        // Go adapter.go:151-168: run context + invocation binding + tracking;
        // early exits cancel and drain unless the run parked.
        let stream_token = self.reg.run_context(&run.cancel);
        let bind = InvocationBind::spawn(&run.cancel, stream_token.clone());
        // Context's values map is private; cancel is the field the runtime
        // and provider cancellation observe.
        let mut ctx = Context::background();
        ctx.cancel = stream_token.clone();
        let events = self.reg.track(rt.run_stream(&ctx, shared.clone()));

        let paused = Arc::new(PausedRun {
            task_id: info.task_id.clone(),
            context_id: info.context_id.clone(),
            rt: Some(rt),
            sess: Some(shared),
            events: Mutex::new(Some(events)),
            cancel: stream_token,
            grant: String::new(),
            call_id: String::new(),
            raw_args: String::new(),
            created: Instant::now(),
            user: run.exec_ctx.user.clone(),
        });

        // Go adapter.go:165-168: !pumpEvents → stop + cancelAndDrain.
        if !self
            .pump_events(emit, &info, &paused, &bind, &run.cancel)
            .await
        {
            bind.stop();
            self.reg.cancel_and_drain(&paused).await;
        }
    }

    /// Go `resumePausedRun`: delivers the client's decision to a parked run
    /// and continues consuming its event stream. The caller took the run out
    /// of the registry, so this owns it: cancel and drain unless it parks
    /// again.
    async fn resume_paused_run(
        &self,
        run: Execution<'_>,
        emit: &mut Emit<'_>,
        ticket: Arc<ResumeTicket>,
    ) {
        let paused = ticket.run.clone();
        let info = TaskInfo {
            task_id: paused.task_id.clone(),
            context_id: paused.context_id.clone(),
        };
        let bind = InvocationBind::spawn(&run.cancel, paused.cancel.clone());
        let req = resume_decision(&ticket.response, &paused.grant);
        if req.kind == ResumeType::ApproveTool {
            // The next turn reloads the session from the store; persist the
            // grant now, as serve api does, so it does not ask again. Go
            // passes the live session pointer; the port snapshots it so the
            // RwLock guard is not held across the await.
            if let Some(sess) = paused.sess.as_ref() {
                sess.write().unwrap().append_permission_allow(&paused.grant);
                let snap = sess.read().unwrap().clone();
                if let Err(e) = self.store.update_session(&snap).await {
                    tracing::warn!(
                        session_id = %snap.id,
                        error = %e,
                        "Failed to persist tool approval"
                    );
                }
            }
        }
        let mut ctx = Context::background();
        ctx.cancel = run.cancel.clone();
        if let Some(rt) = paused.rt.as_ref() {
            rt.resume(&ctx, req);
        }

        if !self
            .pump_events(emit, &info, &paused, &bind, &run.cancel)
            .await
        {
            bind.stop();
            self.reg.cancel_and_drain(&paused).await;
        }
    }

    /// Go `pumpEvents`: converts runtime events to A2A stream events and
    /// emits them. When a tool call needs approval it detaches the run from
    /// the invocation (`stop`), parks it in the registry, emits an
    /// INPUT_REQUIRED status and returns true so the caller leaves the
    /// runtime alive. Returns false on normal completion, error, early stop
    /// or invocation cancellation (module doc: cancellation finalizes
    /// COMPLETED exactly as Go's adka2a chain does).
    async fn pump_events(
        &self,
        emit: &mut Emit<'_>,
        info: &TaskInfo,
        run: &Arc<PausedRun>,
        bind: &InvocationBind,
        invocation: &CancellationToken,
    ) -> bool {
        let mut content_builder = String::new();
        let mut partial_id: Option<ArtifactId> = None;
        let mut response_id: Option<ArtifactId> = None;
        let mut receiver = run.events.lock().unwrap().take();

        enum PumpEnd {
            /// Consumer stopped or the invocation ended — nothing more.
            Stopped,
            /// Normal end — COMPLETED status still to emit.
            Completed,
            /// Parked on a tool confirmation — INPUT_REQUIRED to emit.
            HandedOff(TaskStatusUpdateEvent),
            /// Runtime error — FAILED + Err already emitted.
            Failed,
        }

        let end = loop {
            let event = {
                let Some(rx) = receiver.as_mut() else {
                    // Receiver already taken (drained elsewhere): treat the
                    // stream as closed, like Go's `<-chan` closed case.
                    break PumpEnd::Completed;
                };
                tokio::select! {
                    _ = invocation.cancelled() => {
                        tracing::debug!(agent = %self.agent_name, "Invocation canceled, stopping agent");
                        break PumpEnd::Completed;
                    }
                    received = rx.recv() => match received {
                        None => {
                            // Go adapter.go:231: the channel closed without a
                            // StreamStopped event; complete the turn rather
                            // than leave it hanging.
                            if !content_builder.is_empty() {
                                let text = std::mem::take(&mut content_builder);
                                if !self.emit_final_text(emit, info, &mut response_id, &text) {
                                    break PumpEnd::Stopped;
                                }
                            }
                            break PumpEnd::Completed;
                        }
                        Some(ev) => ev,
                    },
                }
            };
            // Go adapter.go:243: ctx.Ended() after each event.
            if invocation.is_cancelled() {
                tracing::debug!(agent = %self.agent_name, "Invocation ended, stopping agent");
                break PumpEnd::Completed;
            }

            match event {
                Event::AgentChoice { content, .. } => {
                    content_builder.push_str(&content);
                    if !self.emit_partial_text(emit, info, &mut partial_id, &content) {
                        break PumpEnd::Stopped;
                    }
                }

                Event::ToolCallConfirmation { tool_call, .. } => {
                    if !self.reg.tool_approval() || run.task_id.is_empty() || !bind.stop() {
                        break PumpEnd::Stopped;
                    }
                    // Partial output is discarded when this invocation ends;
                    // emit the text so far as a final chunk so it stays in
                    // the task artifacts.
                    if !content_builder.is_empty() {
                        let text = std::mem::take(&mut content_builder);
                        if !self.emit_final_text(emit, info, &mut response_id, &text) {
                            break PumpEnd::Stopped;
                        }
                    }
                    // Go: parked := *run with grant/callID/rawArgs/created
                    // recomputed; the registry holds the parked copy.
                    let (_decoded, ok) = toolapproval::decode_args(&tool_call.function.arguments);
                    let raw_args = if ok {
                        String::new()
                    } else {
                        tool_call.function.arguments.clone()
                    };
                    let parked_rx = receiver.take().expect("pumped run holds the event stream");
                    let parked = Arc::new(PausedRun {
                        task_id: run.task_id.clone(),
                        context_id: run.context_id.clone(),
                        rt: run.rt.clone(),
                        sess: run.sess.clone(),
                        events: Mutex::new(Some(parked_rx)),
                        cancel: run.cancel.clone(),
                        // Computed once: the grant announced to the client is
                        // the one stored. Empty for a command call that
                        // cannot be scoped to its command.
                        grant: scoped_permission_pattern(&tool_call),
                        call_id: tool_call.id.clone(),
                        raw_args,
                        created: Instant::now(),
                        user: run.user.clone(),
                    });
                    self.reg
                        .run_hook(ApprovalHookPoint::BeforePark, &run.task_id);
                    self.reg.park(parked).await;
                    self.reg
                        .run_hook(ApprovalHookPoint::AfterPark, &run.task_id);
                    break PumpEnd::HandedOff(input_required_event(info, &tool_call));
                }

                Event::Error { error, .. } => {
                    // Go: yield(nil, err) → adka2a wraps "agent run failed:
                    // %w" into the FAILED status.
                    self.fail(emit, info, &partial_id, &error);
                    break PumpEnd::Failed;
                }

                // Go: empty builder → keep looping until the channel closes;
                // the remaining runtime events have no switch case either.
                Event::StreamStopped { .. } if !content_builder.is_empty() => {
                    let text = std::mem::take(&mut content_builder);
                    if !self.emit_final_text(emit, info, &mut response_id, &text) {
                        break PumpEnd::Stopped;
                    }
                    break PumpEnd::Completed;
                }

                _ => {}
            }
        };

        // The parked copy owns the receiver on handoff; every other path
        // returns it so cancel_and_drain can wait for the stream to close.
        if !matches!(end, PumpEnd::HandedOff(_)) {
            if let Some(rx) = receiver {
                *run.events.lock().unwrap() = Some(rx);
            }
        }

        match end {
            // Go: pumpEvents returns false on normal completion, error or
            // early stop; adka2a then emits the terminal status.
            PumpEnd::Completed => {
                self.finalize(emit, info, &partial_id, TaskState::Completed, None);
                false
            }
            PumpEnd::Stopped | PumpEnd::Failed => false,
            PumpEnd::HandedOff(ir) => {
                if let Some(id) = &partial_id {
                    let _ = self.emit_partial_reset(emit, info, id);
                }
                // Go: `yield(inputRequiredEvent(...), nil); return true` —
                // the yield result is ignored; the run stays parked either
                // way.
                let _ = emit(Ok(StreamResponse::StatusUpdate(Box::new(ir))));
                true
            }
        }
    }

    /// Run-phase failure (session lookup, runtime creation, runtime error
    /// event): Go yields `(nil, err)`; adka2a turns it into a FAILED status
    /// (`agent run failed: {cause}`, `adk_is_error_message` part metadata)
    /// preceded by the partial-artifact reset when partials were emitted.
    fn fail(
        &self,
        emit: &mut Emit<'_>,
        info: &TaskInfo,
        partial_id: &Option<ArtifactId>,
        cause: &str,
    ) {
        if let Some(id) = partial_id {
            // Go writeFinalTaskStatus: a rejected reset stops the sequence.
            if !self.emit_partial_reset(emit, info, id) {
                return;
            }
        }
        let mut part = Part::text(format!("agent run failed: {cause}"));
        let mut meta = Map::new();
        meta.insert("adk_is_error_message".into(), Value::Bool(true));
        part.metadata = Some(meta);
        let msg = Message::for_task(MessageRole::Agent, info, vec![part]);
        let event = TaskStatusUpdateEvent::new_event(info, TaskState::Failed, Some(msg));
        let _ = emit(Ok(StreamResponse::StatusUpdate(Box::new(event))));
        // Go's `yield(nil, err)`: the bare cause travels as the Err item.
        let _ = emit(Err(A2aError::new(
            ErrorKind::InternalError,
            cause.to_string(),
        )));
    }

    /// Go `writeFinalTaskStatus` tail: partial reset (when partials were
    /// emitted) + the terminal status.
    fn finalize(
        &self,
        emit: &mut Emit<'_>,
        info: &TaskInfo,
        partial_id: &Option<ArtifactId>,
        state: TaskState,
        msg: Option<Message>,
    ) {
        if let Some(id) = partial_id {
            if !self.emit_partial_reset(emit, info, id) {
                return;
            }
        }
        let event = TaskStatusUpdateEvent::new_event(info, state, msg);
        let _ = emit(Ok(StreamResponse::StatusUpdate(Box::new(event))));
    }

    /// Go `newLegacyPartialArtifactUpdate`: ephemeral artifact, one chunk,
    /// `adk_partial=true` everywhere, `append=false` (consumers replace the
    /// ephemeral artifact per update).
    fn emit_partial_text(
        &self,
        emit: &mut Emit<'_>,
        info: &TaskInfo,
        partial_id: &mut Option<ArtifactId>,
        chunk: &str,
    ) -> bool {
        let id = partial_id.get_or_insert_with(new_artifact_id);
        let mut part = Part::text(chunk);
        part.metadata = Some(partial_meta());
        let mut event = TaskArtifactUpdateEvent::new_event(info, vec![part]);
        event.artifact.artifact_id = id.clone();
        event.artifact.metadata = Some(partial_meta());
        event.metadata = Some(partial_meta());
        emit(Ok(StreamResponse::ArtifactUpdate(Box::new(event))))
    }

    /// Go `newLegacyArtifactUpdate`: the sealed response artifact carrying
    /// the accumulated text, `adk_partial=false` on the event only.
    fn emit_final_text(
        &self,
        emit: &mut Emit<'_>,
        info: &TaskInfo,
        response_id: &mut Option<ArtifactId>,
        text: &str,
    ) -> bool {
        let id = response_id.get_or_insert_with(new_artifact_id);
        let mut event = TaskArtifactUpdateEvent::new_event(info, vec![Part::text(text)]);
        event.artifact.artifact_id = id.clone();
        let mut meta = Map::new();
        meta.insert("adk_partial".into(), Value::Bool(false));
        event.metadata = Some(meta);
        emit(Ok(StreamResponse::ArtifactUpdate(Box::new(event))))
    }

    /// Go `legacyArtifactMaker.makeFinalUpdate`: seal the ephemeral partial
    /// artifact with an empty DataPart + `last_chunk=true` so consumers
    /// erase its parts.
    fn emit_partial_reset(
        &self,
        emit: &mut Emit<'_>,
        info: &TaskInfo,
        partial_id: &ArtifactId,
    ) -> bool {
        let mut part = Part::data(Value::Object(Map::new()));
        part.metadata = Some(partial_meta());
        let mut event = TaskArtifactUpdateEvent::new_event(info, vec![part]);
        event.artifact.artifact_id = partial_id.clone();
        event.artifact.metadata = Some(partial_meta());
        event.metadata = Some(partial_meta());
        event.last_chunk = true;
        emit(Ok(StreamResponse::ArtifactUpdate(Box::new(event))))
    }
}

/// Go `metadataPartialKey` = `adk_partial` (adka2a metadata.go).
fn partial_meta() -> Map<String, Value> {
    let mut meta = Map::new();
    meta.insert("adk_partial".into(), Value::Bool(true));
    meta
}

/// Go `inputRequiredEvent` (approval.go:554) plus its adka2a wire conversion
/// (`inputRequiredProcessor` + `ToA2AParts`/`toA2ADataPart`): an
/// INPUT_REQUIRED status whose message carries the pending call as a
/// DataPart flagged `adk_type=function_call` + `adk_is_long_running=true` —
/// the shape [`crate::approval::annotate_approval_parts`] matches on.
///
/// Go builds an ADK event with a `genai.FunctionCall` part and lets adka2a
/// convert it; the DataPart keys are the genai JSON tags (`id`, `name`,
/// `args`, all `omitempty`), so a decode failure or empty arguments leave
/// `args` **absent** (not null). Go asserts on the ADK event's
/// `Author`/`LongRunningToolIDs`; the wire event has no author, and the
/// long-running marking lives in the part metadata (module doc).
pub(crate) fn input_required_event(info: &TaskInfo, tc: &ToolCall) -> TaskStatusUpdateEvent {
    let (args, ok) = toolapproval::decode_args(&tc.function.arguments);
    let mut data = Map::new();
    if !tc.id.is_empty() {
        data.insert("id".into(), Value::String(tc.id.clone()));
    }
    if !tc.function.name.is_empty() {
        data.insert("name".into(), Value::String(tc.function.name.clone()));
    }
    if ok {
        if let Some(m) = args {
            if !m.is_empty() {
                data.insert("args".into(), Value::Object(m));
            }
        }
    }
    let mut part = Part::data(Value::Object(data));
    let mut meta = Map::new();
    meta.insert("adk_type".into(), Value::String("function_call".into()));
    meta.insert("adk_is_long_running".into(), Value::Bool(true));
    part.metadata = Some(meta);
    // Go: adka2a builds the IR message with a2a.NewMessage (no task
    // stamping); the FAILED path uses NewMessageForTask.
    let msg = Message::new(MessageRole::Agent, vec![part]);
    TaskStatusUpdateEvent::new_event(info, TaskState::InputRequired, Some(msg))
}

#[async_trait]
impl AgentExecutor for DockerAgentAdapter {
    /// Go chain: `executorWrapper.Execute` → `adka2a.Executor.Execute`
    /// (SubmittedTask + WORKING) → the ADK agent's Run = `runDockerAgent`.
    /// This port merges the two executor layers (module doc).
    async fn execute(&self, run: Execution<'_>, emit: &mut Emit<'_>) {
        let info = run.exec_ctx.task_info();

        // Go adka2a executor.go:210: a request that created the task gets a
        // SubmittedTask event first (the message is guaranteed present by
        // the wire layer; Go errors "message not provided" otherwise).
        if run.exec_ctx.stored_task.is_none() {
            if let Some(msg) = run.exec_ctx.message.as_deref() {
                let task = Task::new_submitted(&info, msg.clone());
                if !emit(Ok(StreamResponse::Task(Box::new(task)))) {
                    return;
                }
            }
        }

        // Go adka2a executor.go:227: WORKING before the runner invocation.
        let working = TaskStatusUpdateEvent::new_event(&info, TaskState::Working, None);
        if !emit(Ok(StreamResponse::StatusUpdate(Box::new(working)))) {
            return;
        }

        // Go adapter.go:82-86: the executor took the run parked for this
        // task because the message answers its pending call: resume it.
        if let Some(ticket) = run.resume.clone() {
            ticket.mark_used();
            self.resume_paused_run(run, emit, ticket).await;
            return;
        }

        self.run_docker_agent(run, emit).await;
    }

    /// Go: the docker-agent adapter has no Cancel of its own (adka2a's
    /// cancels child tasks; the registry-driven cancel lives in
    /// [`crate::executor_wrapper`]). The trait's simplest implementation:
    /// one CANCELED status update.
    async fn cancel(&self, exec_ctx: &ExecutorContext, emit: &mut Emit<'_>) {
        let info = exec_ctx.task_info();
        let event = TaskStatusUpdateEvent::new_event(&info, TaskState::Canceled, None);
        let _ = emit(Ok(StreamResponse::StatusUpdate(Box::new(event))));
    }

    /// Go: no cleaner on the ADK adapter (the wrapper settles parks).
    async fn cleanup(
        &self,
        _exec_ctx: &ExecutorContext,
        _result: Option<SendMessageResult>,
        _err: Option<A2aError>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    //! Ports of Go `pkg/a2a/adapter_test.go` (3 `func Test`),
    //! `adapter_run_test.go` (13) and `adapter_drain_test.go` (2): 18 test
    //! functions + 14 subtests. Go asserts ADK `*adksession.Event` values;
    //! this port asserts the A2A wire events the merged adapter emits
    //! (module doc). Mapping:
    //!
    //! - TestNewDockerAgentAdapter → [`new_docker_agent_adapter`]
    //! - TestNewCAgentAdapter_NonExistent → [`new_cagent_adapter_non_existent`]
    //! - TestContentToMessage (5 subtests) → [`content_to_message`]
    //! - TestFakeInvocationContext_WithICDelta → N/A: Rust has no ADK
    //!   InvocationContext interface to fake; [`ExecutorContext`] is a plain
    //!   struct tests build directly (no delta-copy harness to guard).
    //! - TestRunDockerAgent_StreamsPartialAndFinalEvents →
    //!   [`run_docker_agent_streams_partial_and_final_events`]
    //! - TestRunDockerAgent_ErrorEventStopsIteration →
    //!   [`run_docker_agent_error_event_stops_iteration`]
    //! - TestRunDockerAgent_EmptyStreamEmitsNoFinalEvent →
    //!   [`run_docker_agent_empty_stream_emits_no_final_event`]
    //! - TestRunDockerAgent_ConsumerStopsEarly →
    //!   [`run_docker_agent_consumer_stops_early`]
    //! - TestRunDockerAgent_EndedInvocationStopsIteration →
    //!   [`run_docker_agent_ended_invocation_stops_iteration`]
    //! - TestRunDockerAgent_NewSessionUsesA2ASettings →
    //!   [`run_docker_agent_new_session_uses_a2a_settings`]
    //! - TestRunDockerAgent_RejectsNonA2ASessionCollision (3 subtests) →
    //!   [`run_docker_agent_rejects_non_a2a_session_collision`]
    //! - TestRunDockerAgent_ExplicitSafety (4 subtests) →
    //!   [`run_docker_agent_explicit_safety`]
    //! - TestRunDockerAgent_ResumedSessionDoesNotExceedServerSafety →
    //!   [`run_docker_agent_resumed_session_does_not_exceed_server_safety`]
    //! - TestRunDockerAgent_ResumedSaferSessionIsPreserved →
    //!   [`run_docker_agent_resumed_safer_session_is_preserved`]
    //! - TestRunDockerAgent_ResumesExistingSession →
    //!   [`run_docker_agent_resumes_existing_session`]
    //! - TestRunDockerAgent_RuntimeCreationError →
    //!   [`run_docker_agent_runtime_creation_error`]
    //! - TestRunDockerAgent_EarlyStopCancelsAndDrainsRuntime (2 subtests) →
    //!   [`run_docker_agent_early_stop_cancels_and_drains_runtime`]
    //! - TestRunDockerAgent_StopsBackgroundAgentsWhenTheRunEnds → deferred:
    //!   needs the builtin agent tool (run_background_agent), not ported.

    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::{Context as TaskContext, Poll};

    use futures::{Stream, StreamExt};
    use ruagent_core::chat::MessageRole as ChatRole;
    use ruagent_core::chat::{
        Message as ChatMessage, MessageDelta, MessageStreamChoice, MessageStreamResponse,
    };
    use ruagent_core::provider::{MessageStream, ModelId, Provider};
    use ruagent_core::tools::Tool;
    use ruagent_core::{Error, Result as CoreResult};
    use ruagent_runtime::session::store::InMemorySessionStore;
    use ruagent_runtime::testutil::{FakeProvider, StreamBuilder};
    use ruagent_teamloader::servesafety::Source;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::types::PartContent;

    const TEST_WORKSPACE_ROOT: &str = "/srv/a2a-workspace";

    /// Go `testApprovals`: a disabled approval registry (tool approval off;
    /// its context is unused when disabled).
    fn test_approvals() -> ApprovalRegistry {
        ApprovalRegistry::new(CancellationToken::new(), false)
    }

    fn resolved(policy: SafetyPolicy) -> Resolved {
        Resolved {
            policy,
            source: Source::Default,
        }
    }

    fn make_adapter(
        team: Arc<Team>,
        store: Arc<dyn Store>,
        policy: SafetyPolicy,
    ) -> DockerAgentAdapter {
        DockerAgentAdapter::new(
            team,
            "root",
            store,
            resolved(policy),
            TEST_WORKSPACE_ROOT,
            test_approvals(),
        )
        .expect("constructor must succeed")
    }

    fn exec_ctx(context_id: &str, text: &str) -> ExecutorContext {
        ExecutorContext {
            task_id: "test-task".to_string(),
            context_id: context_id.to_string(),
            message: Some(Box::new(Message::new(
                MessageRole::User,
                vec![Part::text(text)],
            ))),
            ..Default::default()
        }
    }

    /// Go `collectRunEvents`: run the adapter, collecting every emitted item;
    /// `on_item` returning false stops the run (Go: the consumer `break`s).
    async fn run_and_collect<F>(
        adapter: &DockerAgentAdapter,
        exec_ctx: &ExecutorContext,
        cancel: CancellationToken,
        mut on_item: F,
    ) -> Vec<Result<StreamResponse, A2aError>>
    where
        F: FnMut(&Result<StreamResponse, A2aError>) -> bool + Send,
    {
        let mut out = Vec::new();
        let run = Execution {
            exec_ctx,
            cancel,
            resume: None,
        };
        let mut emit = |item: Result<StreamResponse, A2aError>| {
            let keep = on_item(&item);
            out.push(item);
            keep
        };
        adapter.run_docker_agent(run, &mut emit).await;
        out
    }

    async fn collect_all(
        adapter: &DockerAgentAdapter,
        exec_ctx: &ExecutorContext,
    ) -> Vec<Result<StreamResponse, A2aError>> {
        run_and_collect(adapter, exec_ctx, CancellationToken::new(), |_| true).await
    }

    fn artifact_items(items: &[Result<StreamResponse, A2aError>]) -> Vec<&TaskArtifactUpdateEvent> {
        items
            .iter()
            .filter_map(|r| match r {
                Ok(StreamResponse::ArtifactUpdate(e)) => Some(&**e),
                _ => None,
            })
            .collect()
    }

    fn status_items(items: &[Result<StreamResponse, A2aError>]) -> Vec<&TaskStatusUpdateEvent> {
        items
            .iter()
            .filter_map(|r| match r {
                Ok(StreamResponse::StatusUpdate(e)) => Some(&**e),
                _ => None,
            })
            .collect()
    }

    fn final_state(items: &[Result<StreamResponse, A2aError>]) -> Option<TaskState> {
        status_items(items).last().map(|e| e.status.state)
    }

    fn meta_bool(meta: &Option<Map<String, Value>>, key: &str) -> Option<bool> {
        meta.as_ref()?.get(key)?.as_bool()
    }

    fn event_partial(e: &TaskArtifactUpdateEvent) -> Option<bool> {
        meta_bool(&e.metadata, "adk_partial")
    }

    fn artifact_partial(e: &TaskArtifactUpdateEvent) -> Option<bool> {
        meta_bool(&e.artifact.metadata, "adk_partial")
    }

    fn part_partial(p: &Part) -> Option<bool> {
        meta_bool(&p.metadata, "adk_partial")
    }

    fn artifact_text(e: &TaskArtifactUpdateEvent) -> &str {
        e.artifact
            .parts
            .first()
            .map(Part::text_content)
            .unwrap_or("")
    }

    fn status_message_text(e: &TaskStatusUpdateEvent) -> String {
        match &e.status.message {
            Some(m) => m
                .parts
                .iter()
                .map(Part::text_content)
                .collect::<Vec<_>>()
                .join("\n"),
            None => String::new(),
        }
    }

    fn team_with_provider(prov: Arc<dyn Provider>) -> Arc<Team> {
        let root = Agent::builder("root", "You are a test agent")
            .with_model(prov)
            .build();
        Arc::new(Team::new(vec![root]))
    }

    /// Go `newMockTeam`: a single "root" agent whose model streams the given
    /// content chunks followed by a terminal stop with usage.
    fn mock_team(chunks: &[&str]) -> Arc<Team> {
        let mut builder = StreamBuilder::new();
        for c in chunks {
            builder = builder.add_content(c);
        }
        builder = builder.add_stop_with_usage(3, 7);
        team_with_provider(FakeProvider::with_stream("test/mock-model", builder))
    }

    /// Go `stallingStream`: yields its chunks, then parks until the model
    /// call's context is cancelled (Go: `<-s.ctx.Done()` + `ctx.Err()`).
    /// `closed` mirrors Go's `Close()`: the runtime signals it is done with
    /// the stream — in Rust the stream is dropped once the run task ends,
    /// which `cancel_and_drain` awaits before the adapter returns.
    struct StallingStream {
        inner: MessageStream,
        closed: Arc<AtomicBool>,
    }

    impl Stream for StallingStream {
        type Item = CoreResult<MessageStreamResponse>;

        fn poll_next(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Self::Item>> {
            self.get_mut().inner.as_mut().poll_next(cx)
        }
    }

    impl Drop for StallingStream {
        fn drop(&mut self) {
            self.closed.store(true, Ordering::SeqCst);
        }
    }

    fn stalling_stream(
        ctx: Context,
        chunks: Vec<String>,
        closed: Arc<AtomicBool>,
    ) -> MessageStream {
        let head = futures::stream::iter(chunks.into_iter().map(|c| {
            Ok::<MessageStreamResponse, Error>(MessageStreamResponse {
                choices: vec![MessageStreamChoice {
                    index: 0,
                    delta: MessageDelta {
                        content: c,
                        ..Default::default()
                    },
                    finish_reason: None,
                }],
                ..Default::default()
            })
        }));
        let tail = futures::stream::once(async move {
            ctx.cancelled().await;
            Err(Error::Cancelled)
        });
        Box::pin(StallingStream {
            inner: head.chain(tail).boxed(),
            closed,
        })
    }

    /// Go `stallingProvider`: records the model-call context, then hands out
    /// a stream that only stops on cancellation.
    struct StallingProvider {
        chunks: Vec<String>,
        seen: Mutex<Option<(Context, Arc<AtomicBool>)>>,
    }

    #[async_trait]
    impl Provider for StallingProvider {
        fn id(&self) -> ModelId {
            ModelId::parse("test/mock-model").unwrap_or_default()
        }

        async fn create_chat_completion_stream(
            &self,
            ctx: &Context,
            _messages: &[ChatMessage],
            _tools: &[Tool],
        ) -> CoreResult<MessageStream> {
            let closed = Arc::new(AtomicBool::new(false));
            *self.seen.lock().unwrap() = Some((ctx.clone(), closed.clone()));
            Ok(stalling_stream(ctx.clone(), self.chunks.clone(), closed))
        }
    }

    // Go TestNewDockerAgentAdapter. The team is built manually (module doc:
    // teamloader::load is not ported yet).
    #[test]
    fn new_docker_agent_adapter() {
        let root = Agent::builder("root", "You are a test agent")
            .with_description("A2A test agent")
            .build();
        let team = Arc::new(Team::new(vec![root]));
        let adapter = DockerAgentAdapter::new(
            team,
            "root",
            Arc::new(InMemorySessionStore::new()),
            resolved(SafetyPolicy::Restricted),
            TEST_WORKSPACE_ROOT,
            test_approvals(),
        )
        .expect("constructor must succeed");
        assert_eq!(adapter.agent_name(), "root");
        assert!(!adapter.description().is_empty());
        assert_eq!(adapter.description(), "A2A test agent");
    }

    // Go TestNewCAgentAdapter_NonExistent.
    #[test]
    fn new_cagent_adapter_non_existent() {
        let team = Arc::new(Team::new(vec![Agent::new("root", "You are a test agent")]));
        let err = match DockerAgentAdapter::new(
            team,
            "nonexistent",
            Arc::new(InMemorySessionStore::new()),
            resolved(SafetyPolicy::Restricted),
            TEST_WORKSPACE_ROOT,
            test_approvals(),
        ) {
            Err(e) => e,
            Ok(_) => panic!("constructor must fail for a missing agent"),
        };
        assert!(
            err.message.contains("failed to get agent"),
            "{}",
            err.message
        );
    }

    // Go TestContentToMessage (5 subtests), via ctx.rs join_text_parts.
    #[test]
    fn content_to_message() {
        for (name, msg, expected) in [
            ("nil_content", Message::new(MessageRole::User, vec![]), ""),
            (
                "single_text_part",
                Message::new(MessageRole::User, vec![Part::text("Hello, world!")]),
                "Hello, world!",
            ),
            (
                "multiple_text_parts",
                Message::new(
                    MessageRole::User,
                    vec![Part::text("First part"), Part::text("Second part")],
                ),
                "First part\nSecond part",
            ),
            (
                "empty_parts",
                Message::new(MessageRole::User, vec![Part::text("")]),
                "",
            ),
            (
                "mixed_empty_and_text",
                Message::new(
                    MessageRole::User,
                    vec![Part::text(""), Part::text("Non-empty"), Part::text("")],
                ),
                "Non-empty",
            ),
        ] {
            assert_eq!(join_text_parts(&msg), expected, "subtest {name}");
        }
    }

    // Go TestRunDockerAgent_StreamsPartialAndFinalEvents. Go sees 3 ADK
    // events (2 partials + 1 final); the wire port adds the partial reset and
    // COMPLETED that adka2a emits after pumpEvents (module doc). Go asserts
    // Author/Content.Role/FinishReason — the wire events carry no author.
    #[tokio::test]
    async fn run_docker_agent_streams_partial_and_final_events() {
        let store = Arc::new(InMemorySessionStore::new());
        let adapter = make_adapter(
            mock_team(&["Hello, ", "world!"]),
            store,
            SafetyPolicy::Restricted,
        );
        let items = collect_all(&adapter, &exec_ctx("a2a-ctx-events", "Hi there")).await;

        assert_eq!(items.len(), 5);
        for item in &items {
            assert!(item.is_ok(), "every wire event must succeed");
        }

        let arts = artifact_items(&items);
        assert_eq!(arts.len(), 4);

        // Partials: ephemeral artifact, adk_partial=true on event + artifact +
        // part, append=false (Go newLegacyPartialArtifactUpdate).
        assert_eq!(artifact_text(arts[0]), "Hello, ");
        assert_eq!(artifact_text(arts[1]), "world!");
        for a in [arts[0], arts[1]] {
            assert_eq!(event_partial(a), Some(true));
            assert_eq!(artifact_partial(a), Some(true));
            assert_eq!(part_partial(&a.artifact.parts[0]), Some(true));
            assert!(!a.append);
            assert!(!a.last_chunk);
        }
        assert_eq!(
            arts[0].artifact.artifact_id, arts[1].artifact.artifact_id,
            "both partials share the ephemeral artifact id"
        );
        assert_eq!(arts[0].task_id, "test-task");
        assert_eq!(arts[0].context_id, "a2a-ctx-events");

        // Final text: separate response artifact, adk_partial=false on the
        // event only (Go newLegacyArtifactUpdate).
        assert_eq!(artifact_text(arts[2]), "Hello, world!");
        assert_eq!(event_partial(arts[2]), Some(false));
        assert!(arts[2].artifact.metadata.is_none());
        assert!(arts[2].artifact.parts[0].metadata.is_none());
        assert_ne!(arts[2].artifact.artifact_id, arts[0].artifact.artifact_id);

        // Reset: seals the partial artifact (empty DataPart, last_chunk).
        assert_eq!(arts[3].artifact.artifact_id, arts[0].artifact.artifact_id);
        assert!(arts[3].last_chunk);
        assert!(matches!(
            &arts[3].artifact.parts[0].content,
            PartContent::Data(v) if v.is_object() && v.as_object().is_some_and(Map::is_empty)
        ));
        assert_eq!(event_partial(arts[3]), Some(true));

        // COMPLETED, no message.
        let sts = status_items(&items);
        assert_eq!(sts.len(), 1);
        assert_eq!(sts[0].status.state, TaskState::Completed);
        assert!(sts[0].status.message.is_none());
    }

    // Go TestRunDockerAgent_ErrorEventStopsIteration. Go yields (nil, err)
    // and stops; the wire port emits the FAILED status plus the bare-cause
    // Err item (module doc).
    #[tokio::test]
    async fn run_docker_agent_error_event_stops_iteration() {
        let store = Arc::new(InMemorySessionStore::new());
        let adapter = make_adapter(
            team_with_provider(FakeProvider::failing(
                "test/mock-model",
                "simulated stream failure",
            )),
            store,
            SafetyPolicy::Restricted,
        );
        let items = collect_all(&adapter, &exec_ctx("a2a-ctx-error", "Hi")).await;

        assert_eq!(items.len(), 2);
        let sts = status_items(&items);
        assert_eq!(sts.len(), 1);
        assert_eq!(sts[0].status.state, TaskState::Failed);
        let msg = status_message_text(sts[0]);
        assert!(msg.contains("agent run failed: "), "{msg}");
        assert!(msg.contains("simulated stream failure"), "{msg}");
        let status_msg = sts[0]
            .status
            .message
            .as_ref()
            .expect("FAILED carries the error message");
        assert_eq!(
            meta_bool(&status_msg.parts[0].metadata, "adk_is_error_message"),
            Some(true)
        );
        match &items[1] {
            Err(e) => assert!(
                e.message.contains("simulated stream failure"),
                "{}",
                e.message
            ),
            Ok(_) => panic!("the run must end with an Err item"),
        }
    }

    // Go TestRunDockerAgent_EmptyStreamEmitsNoFinalEvent: an empty stream
    // (stop without content) produces no artifact events — the StreamStopped
    // branch only flushes accumulated content.
    #[tokio::test]
    async fn run_docker_agent_empty_stream_emits_no_final_event() {
        let store = Arc::new(InMemorySessionStore::new());
        let adapter = make_adapter(mock_team(&[]), store, SafetyPolicy::Restricted);
        let items = collect_all(&adapter, &exec_ctx("a2a-ctx-empty", "Hi")).await;

        assert!(
            artifact_items(&items).is_empty(),
            "an empty stream emits no artifact"
        );
        let sts = status_items(&items);
        assert_eq!(sts.len(), 1);
        assert_eq!(sts[0].status.state, TaskState::Completed);
    }

    // Go TestRunDockerAgent_ConsumerStopsEarly: the consumer breaks after the
    // first event, so only the first partial is delivered and no terminal
    // status follows.
    #[tokio::test]
    async fn run_docker_agent_consumer_stops_early() {
        let store = Arc::new(InMemorySessionStore::new());
        let adapter = make_adapter(
            mock_team(&["first", "second"]),
            store,
            SafetyPolicy::Restricted,
        );
        let items = run_and_collect(
            &adapter,
            &exec_ctx("a2a-ctx-early-stop", "Hi"),
            CancellationToken::new(),
            |item| !matches!(item, Ok(StreamResponse::ArtifactUpdate(_))),
        )
        .await;

        assert_eq!(items.len(), 1);
        let arts = artifact_items(&items);
        assert_eq!(arts.len(), 1);
        assert_eq!(artifact_text(arts[0]), "first");
        assert_eq!(event_partial(arts[0]), Some(true));
        assert!(
            status_items(&items).is_empty(),
            "no terminal status after an early stop"
        );
    }

    // Go TestRunDockerAgent_EndedInvocationStopsIteration: ending the
    // invocation after the first chunk stops the adapter before it yields the
    // second chunk or a final event. Go's ADK loop yields 1 event; the merged
    // port still finalizes COMPLETED (module doc: cancellation finalizes).
    #[tokio::test]
    async fn run_docker_agent_ended_invocation_stops_iteration() {
        let store = Arc::new(InMemorySessionStore::new());
        let adapter = make_adapter(
            mock_team(&["first", "second"]),
            store,
            SafetyPolicy::Restricted,
        );
        let invocation = CancellationToken::new();
        let token = invocation.clone();
        let items = run_and_collect(
            &adapter,
            &exec_ctx("a2a-ctx-ended", "Hi"),
            invocation,
            move |item| {
                if matches!(item, Ok(StreamResponse::ArtifactUpdate(_))) {
                    token.cancel();
                }
                true
            },
        )
        .await;

        let arts = artifact_items(&items);
        let chunks: Vec<_> = arts.iter().copied().filter(|e| !e.last_chunk).collect();
        assert_eq!(
            chunks.len(),
            1,
            "the second chunk and the final event must not be emitted"
        );
        assert_eq!(artifact_text(chunks[0]), "first");
        assert!(arts.iter().all(|e| artifact_text(e) != "second"));
        let sts = status_items(&items);
        assert_eq!(sts.len(), 1);
        assert_eq!(sts[0].status.state, TaskState::Completed);
    }

    // Go TestRunDockerAgent_NewSessionUsesA2ASettings.
    #[tokio::test]
    async fn run_docker_agent_new_session_uses_a2a_settings() {
        let store = Arc::new(InMemorySessionStore::new());
        let adapter = make_adapter(
            mock_team(&["answer"]),
            store.clone(),
            SafetyPolicy::Restricted,
        );
        let items = collect_all(&adapter, &exec_ctx("a2a-ctx-new", "What is Docker?")).await;
        // Go: 2 events (partial + final); the wire tail adds reset + COMPLETED.
        let arts = artifact_items(&items);
        assert_eq!(arts.len(), 3);
        assert_eq!(artifact_text(arts[0]), "answer");
        assert_eq!(event_partial(arts[0]), Some(true));
        assert_eq!(artifact_text(arts[1]), "answer");
        assert_eq!(event_partial(arts[1]), Some(false));
        assert!(arts[2].last_chunk, "the partial reset seals the artifact");
        assert_eq!(final_state(&items), Some(TaskState::Completed));

        let stored = store
            .get_session("a2a-ctx-new")
            .await
            .expect("the run must persist the session");
        assert_eq!(stored.id, "a2a-ctx-new");
        assert_eq!(stored.origin, "a2a");
        assert_eq!(stored.title, "A2A Session a2a-ctx-new");
        assert_eq!(stored.safety_policy, SafetyPolicy::Restricted);
        assert!(!stored.tools_approved);
        assert!(stored.non_interactive);
        // runDockerAgent receives the server workspace at startup, so tests
        // use a fixed value rather than reading the process working directory.
        assert_eq!(stored.working_dir, TEST_WORKSPACE_ROOT);

        let msgs = stored.get_all_messages();
        assert!(!msgs.is_empty());
        assert_eq!(msgs[0].message.role, ChatRole::User);
        assert_eq!(msgs[0].message.content, "What is Docker?");
    }

    // Go TestRunDockerAgent_RejectsNonA2ASessionCollision (3 subtests). Go
    // asserts the recording store saw no UpdateSession; the unchanged stored
    // session is the Rust proof.
    #[tokio::test]
    async fn run_docker_agent_rejects_non_a2a_session_collision() {
        for origin in ["run", "", "acp"] {
            let store = Arc::new(InMemorySessionStore::new());
            let existing = Session::new()
                .with_id("a2a-ctx-collision")
                .with_origin(origin)
                .with_title("Private Session")
                .with_user_message("private history");
            store.add_session(&existing).await.expect("seed session");
            let adapter = make_adapter(
                mock_team(&["answer"]),
                store.clone(),
                SafetyPolicy::Restricted,
            );
            let ctx = exec_ctx("a2a-ctx-collision", "A2A request");

            // Two runs: the collision is deterministic, never sticky.
            for _ in 0..2 {
                let items = collect_all(&adapter, &ctx).await;
                assert_eq!(items.len(), 2, "origin {origin:?}");
                let sts = status_items(&items);
                assert_eq!(sts.len(), 1);
                assert_eq!(sts[0].status.state, TaskState::Failed);
                assert!(status_message_text(sts[0]).contains("context ID is not available"));
                match &items[1] {
                    Err(e) => {
                        assert!(e.message.contains("context ID is not available"));
                    }
                    Ok(_) => panic!("the collision must end with an Err item"),
                }
            }

            let stored = store
                .get_session("a2a-ctx-collision")
                .await
                .expect("stored session");
            assert_eq!(stored.origin, origin);
            assert_eq!(stored.title, "Private Session");
            assert_eq!(stored.get_all_messages().len(), 1);
        }
    }

    // Go TestRunDockerAgent_ExplicitSafety (4 subtests).
    #[tokio::test]
    async fn run_docker_agent_explicit_safety() {
        for (name, policy) in [
            ("strict", SafetyPolicy::Strict),
            ("balanced", SafetyPolicy::Balanced),
            ("restricted", SafetyPolicy::Restricted),
            ("autonomous", SafetyPolicy::Autonomous),
        ] {
            let store = Arc::new(InMemorySessionStore::new());
            let adapter = make_adapter(mock_team(&["answer"]), store.clone(), policy);
            let session_id = format!("a2a-ctx-{name}");
            let items = collect_all(&adapter, &exec_ctx(&session_id, "What is Docker?")).await;
            assert_eq!(
                final_state(&items),
                Some(TaskState::Completed),
                "subtest {name}"
            );

            let stored = store
                .get_session(&session_id)
                .await
                .expect("session persisted");
            assert_eq!(stored.safety_policy, policy, "subtest {name}");
            assert_eq!(
                stored.tools_approved,
                policy == SafetyPolicy::Autonomous,
                "subtest {name}"
            );
        }
    }

    // Go TestRunDockerAgent_ResumedSessionDoesNotExceedServerSafety.
    #[tokio::test]
    async fn run_docker_agent_resumed_session_does_not_exceed_server_safety() {
        let store = Arc::new(InMemorySessionStore::new());
        let mut existing = Session::new().with_id("a2a-ctx-ceiling").with_origin("a2a");
        existing.safety_policy = SafetyPolicy::Autonomous;
        store.add_session(&existing).await.expect("seed session");

        let adapter = make_adapter(
            mock_team(&["answer"]),
            store.clone(),
            SafetyPolicy::Balanced,
        );
        let items = collect_all(&adapter, &exec_ctx("a2a-ctx-ceiling", "follow-up question")).await;
        assert_eq!(final_state(&items), Some(TaskState::Completed));

        let stored = store
            .get_session("a2a-ctx-ceiling")
            .await
            .expect("stored session");
        assert_eq!(stored.safety_policy, SafetyPolicy::Balanced);
        assert!(!stored.tools_approved);
        assert!(stored.non_interactive);
    }

    // Go TestRunDockerAgent_ResumedSaferSessionIsPreserved.
    #[tokio::test]
    async fn run_docker_agent_resumed_safer_session_is_preserved() {
        let store = Arc::new(InMemorySessionStore::new());
        let mut existing = Session::new()
            .with_id("a2a-ctx-preserve")
            .with_origin("a2a");
        existing.safety_policy = SafetyPolicy::Strict;
        store.add_session(&existing).await.expect("seed session");

        let adapter = make_adapter(
            mock_team(&["answer"]),
            store.clone(),
            SafetyPolicy::Autonomous,
        );
        let items = collect_all(
            &adapter,
            &exec_ctx("a2a-ctx-preserve", "follow-up question"),
        )
        .await;
        assert_eq!(final_state(&items), Some(TaskState::Completed));

        let stored = store
            .get_session("a2a-ctx-preserve")
            .await
            .expect("stored session");
        assert_eq!(stored.safety_policy, SafetyPolicy::Strict);
        assert!(!stored.tools_approved);
        assert!(stored.non_interactive);
    }

    // Go TestRunDockerAgent_ResumesExistingSession. Go asserts pointer
    // identity (resumed, not recreated); the wire port proves it by the kept
    // title: a recreated session would carry "A2A Session a2a-ctx-resume".
    #[tokio::test]
    async fn run_docker_agent_resumes_existing_session() {
        let store = Arc::new(InMemorySessionStore::new());
        let existing = Session::new()
            .with_id("a2a-ctx-resume")
            .with_origin("a2a")
            .with_title("Existing Title");
        store.add_session(&existing).await.expect("seed session");

        let adapter = make_adapter(
            mock_team(&["resumed answer"]),
            store.clone(),
            SafetyPolicy::Restricted,
        );
        let items = collect_all(&adapter, &exec_ctx("a2a-ctx-resume", "follow-up question")).await;

        let arts = artifact_items(&items);
        assert_eq!(arts.len(), 3);
        assert_eq!(artifact_text(arts[0]), "resumed answer");
        assert_eq!(artifact_text(arts[1]), "resumed answer");
        assert_eq!(final_state(&items), Some(TaskState::Completed));

        let stored = store
            .get_session("a2a-ctx-resume")
            .await
            .expect("stored session");
        assert_eq!(stored.title, "Existing Title");
        assert_eq!(stored.origin, "a2a");
        // Legacy (unset) persisted policy adopts the server's.
        assert_eq!(stored.safety_policy, SafetyPolicy::Restricted);
        assert!(!stored.tools_approved);
        assert!(stored.non_interactive);

        let msgs = stored.get_all_messages();
        assert!(!msgs.is_empty());
        assert_eq!(msgs[0].message.role, ChatRole::User);
        assert_eq!(msgs[0].message.content, "follow-up question");
    }

    // Go TestRunDockerAgent_RuntimeCreationError. Go leaves the ADK agent out
    // of the team so runtime.New fails on the empty team; the merged port
    // resolves the agent from the team, so the failure is reproduced with an
    // agent that has no model (LocalRuntime::build rejects it). The
    // "failed to create runtime" prefix is identical.
    #[tokio::test]
    async fn run_docker_agent_runtime_creation_error() {
        let team = Arc::new(Team::new(vec![Agent::new("root", "You are a test agent")]));
        let store = Arc::new(InMemorySessionStore::new());
        let adapter = make_adapter(team, store, SafetyPolicy::Restricted);
        let items = collect_all(&adapter, &exec_ctx("a2a-ctx-no-team", "Hi")).await;

        assert_eq!(items.len(), 2);
        let sts = status_items(&items);
        assert_eq!(sts.len(), 1);
        assert_eq!(sts[0].status.state, TaskState::Failed);
        assert!(status_message_text(sts[0]).contains("failed to create runtime"));
        match &items[1] {
            Err(e) => assert!(
                e.message.contains("failed to create runtime"),
                "{}",
                e.message
            ),
            Ok(_) => panic!("the failure must end with an Err item"),
        }
    }

    // Go TestRunDockerAgent_EarlyStopCancelsAndDrainsRuntime (2 subtests):
    // when the consumer stops early (or the invocation ends), the adapter
    // must cancel the runtime it started and wait for the stream to close
    // before returning, rather than leaving the model call running.
    #[tokio::test]
    async fn run_docker_agent_early_stop_cancels_and_drains_runtime() {
        // Subtest "consumer breaks".
        {
            let prov = Arc::new(StallingProvider {
                chunks: vec!["first".to_string()],
                seen: Mutex::new(None),
            });
            let store = Arc::new(InMemorySessionStore::new());
            let adapter = make_adapter(
                team_with_provider(prov.clone()),
                store,
                SafetyPolicy::Restricted,
            );
            let items = run_and_collect(
                &adapter,
                &exec_ctx("a2a-ctx-drain-consumer-breaks", "Hi"),
                CancellationToken::new(),
                // Go: `stop` returns true after the first yielded event.
                |item| !matches!(item, Ok(StreamResponse::ArtifactUpdate(_))),
            )
            .await;

            assert_eq!(items.len(), 1, "only the first partial is delivered");
            let arts = artifact_items(&items);
            assert_eq!(arts.len(), 1);
            assert_eq!(artifact_text(arts[0]), "first");
            assert_eq!(event_partial(arts[0]), Some(true));

            let (seen_ctx, closed) = prov
                .seen
                .lock()
                .unwrap()
                .clone()
                .expect("the model must have been called");
            // Go: require.ErrorIs(stream.ctx.Err(), context.Canceled).
            assert!(
                seen_ctx.is_cancelled(),
                "the adapter must cancel the runtime it abandons"
            );
            // Go: assert.True(stream.closed) — the drain awaited stream close.
            assert!(
                closed.load(Ordering::SeqCst),
                "the adapter must drain the runtime stream before returning"
            );
        }

        // Subtest "invocation ended".
        {
            let prov = Arc::new(StallingProvider {
                chunks: vec!["first".to_string(), "second".to_string()],
                seen: Mutex::new(None),
            });
            let store = Arc::new(InMemorySessionStore::new());
            let adapter = make_adapter(
                team_with_provider(prov.clone()),
                store,
                SafetyPolicy::Restricted,
            );
            let invocation = CancellationToken::new();
            let token = invocation.clone();
            let items = run_and_collect(
                &adapter,
                &exec_ctx("a2a-ctx-drain-invocation-ended", "Hi"),
                invocation,
                // Go: `stop` ends the invocation and lets the loop run on.
                move |item| {
                    if matches!(item, Ok(StreamResponse::ArtifactUpdate(_))) {
                        token.cancel();
                    }
                    true
                },
            )
            .await;

            let arts = artifact_items(&items);
            let chunks: Vec<_> = arts.iter().copied().filter(|e| !e.last_chunk).collect();
            assert_eq!(
                chunks.len(),
                1,
                "Go yields 1 event; the second chunk must not reach the consumer"
            );
            assert_eq!(artifact_text(chunks[0]), "first");
            assert_eq!(final_state(&items), Some(TaskState::Completed));

            let (seen_ctx, closed) = prov
                .seen
                .lock()
                .unwrap()
                .clone()
                .expect("the model must have been called");
            assert!(
                seen_ctx.is_cancelled(),
                "the adapter must cancel the runtime it abandons"
            );
            assert!(
                closed.load(Ordering::SeqCst),
                "the adapter must drain the runtime stream before returning"
            );
        }
    }
}
