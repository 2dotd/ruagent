//! Port of docker-agent `pkg/runtime/durable.go`: durable runs. A run record
//! (checkpoint + call journal) is kept in a [`RunStore`] while a run is in
//! progress, so a crashed or suspended run can be continued or discarded.
//!
//! Deviations:
//! - `Store` trait objects cannot be asserted to [`RunStore`], so
//!   [`DurableRuntime::new`] takes the run store explicitly (normally the same
//!   `SqliteSessionStore` the runtime persists sessions in).
//! - The run loop does not yet resume from a checkpoint's phase (Go's
//!   `runStream(..., cp)`): `continue_stream` restores the session, agent and
//!   transcript cut, then starts a fresh stream; the loop state and model
//!   answer stay opaque JSON in the checkpoint.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_core::tools::{ToolCall, ToolCallResult};
use ruagent_core::{Context, Error, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use super::Runtime;
use super::event::{Event, EventSink};
use super::local::LocalRuntime;
use crate::agent::Agent;
use crate::session::instruction_context::InstructionContextState;
use crate::session::run::{Run, RunStore};
use crate::session::{PermissionsConfig, SafetyPolicy, Session, SharedSession};

/// Go `ErrSuspended`: the cancel cause that suspends rather than ends a run.
pub const ERR_SUSPENDED: &str = "run suspended";
/// Go `maxRunCrashes`.
pub const MAX_RUN_CRASHES: i64 = 5;
/// Go `checkpointVersion`.
pub const CHECKPOINT_VERSION: i32 = 1;
/// Go `defaultStreamStoppedDeliveryTimeout` (`streamStoppedTimeout`).
pub const STREAM_STOPPED_TIMEOUT: Duration = Duration::from_secs(5);

/// Go `runPhase`.
pub const PHASE_STARTING: &str = "starting";
pub const PHASE_MODEL: &str = "model";
pub const PHASE_TOOLS: &str = "tools";
pub const PHASE_ANSWERED: &str = "answered";

/// Go `toolexec.CallProgress`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(into = "i32", from = "i32")]
pub enum CallProgress {
    #[default]
    NotStarted,
    Started,
    Recorded,
    Finished,
}

impl From<CallProgress> for i32 {
    fn from(p: CallProgress) -> i32 {
        p as i32
    }
}

impl From<i32> for CallProgress {
    fn from(n: i32) -> Self {
        match n {
            1 => CallProgress::Started,
            2 => CallProgress::Recorded,
            3 => CallProgress::Finished,
            _ => CallProgress::NotStarted,
        }
    }
}

/// Go `toolexec.CallOutcome`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallOutcome {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub canceled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop_run: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stop_message: String,
}

/// Go `toolexec.CallRecord`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CallRecord {
    pub progress: CallProgress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<ToolCallResult>,
    #[serde(default)]
    pub outcome: CallOutcome,
}

/// Go `sessionState`: what a checkpoint restores on the session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction_context: Option<InstructionContextState>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub input_tokens: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub output_tokens: i64,
    #[serde(default)]
    pub safety_policy: SafetyPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<PermissionsConfig>,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// Go `sessionStateOf`.
pub fn session_state_of(sess: &Session) -> SessionState {
    let (input_tokens, output_tokens) = sess.usage();
    SessionState {
        instruction_context: sess.instruction_context_snapshot(),
        input_tokens,
        output_tokens,
        safety_policy: sess.get_safety_policy(),
        permissions: sess.clone_permissions(),
    }
}

impl SessionState {
    /// Go `sessionState.restore`.
    pub fn restore(&self, sess: &mut Session) {
        sess.instruction_context = self.instruction_context.clone();
        sess.set_usage(self.input_tokens, self.output_tokens);
        sess.set_safety_policy(self.safety_policy);
        sess.permissions = self.permissions.clone();
    }
}

/// Go `agentState`: which agent a run was on and how the session routes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentState {
    pub current: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pinned: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub handoffs: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub handoff: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub routed: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub route: String,
}

/// Go `agentStateOf`.
pub fn agent_state_of(sess: &Session, current: &str) -> AgentState {
    AgentState {
        current: current.into(),
        pinned: sess.agent_name.clone(),
        handoffs: sess.allows_agent_handoffs(),
        handoff: sess.handoff_agent().into(),
        routed: sess.is_routed(),
        route: sess.current_route_agent().into(),
    }
}

/// Go `modelAnswer` subset the checkpoint needs; the rest stays opaque.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CheckpointAnswer {
    #[serde(default)]
    pub agent: String,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

/// Go `checkpoint`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub version: i32,
    pub phase: String,
    pub agent: AgentState,
    pub session: SessionState,
    /// Go `runState`, kept opaque until the loop resumes from it.
    #[serde(default)]
    pub state: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<CheckpointAnswer>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub calls: BTreeMap<String, CallRecord>,
}

impl Checkpoint {
    /// Go `runState.RetryOf`, read from the opaque state.
    fn retry_of(&self) -> &str {
        self.state
            .get("retry_of")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
    }
}

fn err(msg: String) -> Error {
    Error::Other(anyhow::anyhow!(msg))
}

/// Go `readCheckpoint`: validates version and phase.
pub fn read_checkpoint(run: &Run) -> Result<Checkpoint> {
    let cp: Checkpoint = serde_json::from_slice(&run.checkpoint).map_err(|e| err(e.to_string()))?;
    if cp.version != CHECKPOINT_VERSION {
        return Err(err(format!(
            "it was written by another version ({}, this one reads {CHECKPOINT_VERSION})",
            cp.version
        )));
    }
    match cp.phase.as_str() {
        PHASE_STARTING | PHASE_MODEL => {}
        PHASE_TOOLS | PHASE_ANSWERED if cp.answer.is_none() => {
            return Err(err(format!(
                "it stands at step {:?} without the answer that step works with",
                cp.phase
            )));
        }
        PHASE_TOOLS | PHASE_ANSWERED => {}
        other => return Err(err(format!("it stands at an unknown step {other:?}"))),
    }
    Ok(cp)
}

/// Go `runRecord`: the in-progress run's checkpoint and call journal.
pub struct RunRecord {
    rt: LocalRuntime,
    runs: Arc<dyn RunStore>,
    sess: SharedSession,
    lost: Mutex<Option<String>>,
    state: Mutex<RecordState>,
}

struct RecordState {
    cp: Checkpoint,
    failed: Option<String>,
}

impl LocalRuntime {
    /// Go `newRunRecord`: none for sub-sessions.
    pub fn new_run_record(
        &self,
        runs: Option<Arc<dyn RunStore>>,
        sess: &SharedSession,
        resume: Option<Checkpoint>,
    ) -> Option<Arc<RunRecord>> {
        let runs = runs?;
        if sess.read().unwrap().is_sub_session() {
            return None;
        }
        let cp = resume.unwrap_or_else(|| Checkpoint {
            version: CHECKPOINT_VERSION,
            phase: PHASE_STARTING.into(),
            ..Default::default()
        });
        Some(Arc::new(RunRecord {
            rt: self.clone(),
            runs,
            sess: sess.clone(),
            lost: Mutex::new(None),
            state: Mutex::new(RecordState { cp, failed: None }),
        }))
    }

    /// Go `turnAgent`: the agent owning the checkpoint's answer, else the
    /// session's.
    pub fn turn_agent(&self, sess: &SharedSession, resume: Option<&Checkpoint>) -> Arc<Agent> {
        if let Some(answer) = resume.and_then(|cp| cp.answer.as_ref()) {
            if let Ok(owner) = self.team().agent(&answer.agent) {
                return owner;
            }
        }
        self.resolve_session_agent(sess)
    }

    /// Go `recordContext`: writes are bounded but not cancelled with the run.
    pub fn record_context(&self, ctx: &Context) -> Context {
        ctx.without_cancel()
    }

    /// Go `stopUnrecorded`: a run whose progress cannot be recorded stops.
    pub async fn stop_unrecorded(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        e: &str,
        events: &EventSink,
    ) -> &'static str {
        if ctx.is_cancelled() {
            return super::loop_steps::TURN_END_REASON_CANCELED;
        }
        let msg = format!("The run stopped because its progress could not be recorded: {e}");
        tracing::error!(agent = a.name(), error = e, "Run record failed");
        self.emit_error(sess, "", &msg, events).await;
        self.notify_error(ctx, a, sess, &msg).await;
        super::loop_steps::TURN_END_REASON_ERROR
    }
}

/// Go `withRunRecord` / `runRecordFrom`: the record rides on the context.
#[derive(Clone)]
struct RunRecordKey(Arc<RunRecord>);

pub fn with_run_record(ctx: &Context, rec: Arc<RunRecord>) -> Context {
    ctx.with_value(RunRecordKey(rec))
}

pub fn run_record_from(ctx: &Context) -> Option<Arc<RunRecord>> {
    ctx.value::<RunRecordKey>().map(|k| k.0.clone())
}

impl RunRecord {
    /// Go `marshal`: refreshes the agent and session halves first.
    fn marshal(&self, st: &mut RecordState) -> Result<Vec<u8>> {
        let s = self.sess.read().unwrap();
        st.cp.agent = agent_state_of(&s, &st.cp.agent.current);
        st.cp.session = session_state_of(&s);
        serde_json::to_vec(&st.cp).map_err(|e| err(e.to_string()))
    }

    /// Go `fail`: the first failure outside cancellation sticks.
    fn fail(&self, st: &mut RecordState, ctx: &Context, e: Error) -> Error {
        if st.failed.is_none() && !ctx.is_cancelled() {
            st.failed = Some(e.to_string());
        }
        e
    }

    /// Go `begin`: records the run as it starts.
    pub async fn begin(
        &self,
        ctx: &Context,
        input: Option<&crate::session::Message>,
    ) -> Result<()> {
        let data = {
            let mut st = self.state.lock().unwrap();
            st.cp.agent.current = self.rt.current_name();
            match self.marshal(&mut st) {
                Ok(d) => d,
                Err(e) => return Err(self.fail(&mut st, ctx, e)),
            }
        };
        let snap = self.sess.read().unwrap().clone();
        let res = self.runs.begin_run(&snap, input, &data).await;
        if let Err(e) = res {
            let mut st = self.state.lock().unwrap();
            return Err(self.fail(&mut st, ctx, e));
        }
        Ok(())
    }

    /// Go `commit`: a new phase with the loop state and answer; the call
    /// journal restarts.
    pub async fn commit(
        &self,
        ctx: &Context,
        phase: &str,
        state: serde_json::Value,
        answer: Option<CheckpointAnswer>,
    ) -> Result<()> {
        {
            let mut st = self.state.lock().unwrap();
            st.cp.phase = phase.into();
            st.cp.agent.current = self.rt.current_name();
            st.cp.state = state;
            st.cp.answer = answer;
            st.cp.calls.clear();
        }
        self.save(ctx).await
    }

    /// Go `save`.
    async fn save(&self, ctx: &Context) -> Result<()> {
        let data = {
            let mut st = self.state.lock().unwrap();
            if let Some(f) = &st.failed {
                return Err(err(f.clone()));
            }
            if ctx.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if let Some(lost) = self.transcript_lost() {
                return Err(self.fail(&mut st, ctx, err(lost)));
            }
            match self.marshal(&mut st) {
                Ok(d) => d,
                Err(e) => return Err(self.fail(&mut st, ctx, e)),
            }
        };
        let sid = self.sess.read().unwrap().id.clone();
        if let Err(e) = self.runs.save_run(&sid, &data).await {
            let mut st = self.state.lock().unwrap();
            return Err(self.fail(&mut st, ctx, e));
        }
        Ok(())
    }

    /// Go `currentAgentIs`.
    pub fn current_agent_is(&self, sess: &SharedSession, name: &str) {
        if !Arc::ptr_eq(&self.sess, sess) {
            return;
        }
        self.state.lock().unwrap().cp.agent.current = name.into();
    }

    /// Go `lose`: the transcript could not be stored; the next save fails.
    pub fn lose(&self, e: &str) {
        let mut l = self.lost.lock().unwrap();
        if l.is_none() {
            *l = Some(e.into());
        }
    }

    /// Go `transcriptLost`.
    pub fn transcript_lost(&self) -> Option<String> {
        self.lost.lock().unwrap().clone()
    }

    /// Go `failure`.
    pub fn failure(&self) -> Option<String> {
        self.state.lock().unwrap().failed.clone()
    }

    /// Go `Journal.Call`.
    pub fn call(&self, call_id: &str) -> CallRecord {
        self.state
            .lock()
            .unwrap()
            .cp
            .calls
            .get(call_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Go `noteCall`.
    async fn note_call(&self, ctx: &Context, call_id: &str, record: CallRecord) -> Result<()> {
        self.state
            .lock()
            .unwrap()
            .cp
            .calls
            .insert(call_id.into(), record);
        self.save(ctx).await
    }

    /// Go `CallStarted`: noted once before the tool runs.
    pub async fn call_started(&self, ctx: &Context, call_id: &str, call: &ToolCall) -> Result<()> {
        {
            let st = self.state.lock().unwrap();
            if st
                .cp
                .calls
                .get(call_id)
                .is_some_and(|c| c.progress == CallProgress::Started)
            {
                return st.failed.clone().map_or(Ok(()), |f| Err(err(f)));
            }
        }
        self.note_call(
            ctx,
            call_id,
            CallRecord {
                progress: CallProgress::Started,
                call: Some(call.clone()),
                ..Default::default()
            },
        )
        .await
    }

    /// Go `CallRecorded`: `record` stores the result in the session first.
    pub async fn call_recorded(
        &self,
        ctx: &Context,
        call_id: &str,
        result: Option<ToolCallResult>,
        record: impl FnOnce(),
    ) -> Result<()> {
        record();
        let call = self.call(call_id).call;
        self.note_call(
            ctx,
            call_id,
            CallRecord {
                progress: CallProgress::Recorded,
                call,
                result,
                ..Default::default()
            },
        )
        .await
    }

    /// Go `CallFinished`.
    pub async fn call_finished(
        &self,
        ctx: &Context,
        call_id: &str,
        outcome: CallOutcome,
        record: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<()> {
        if let Some(record) = record {
            record();
        }
        self.note_call(
            ctx,
            call_id,
            CallRecord {
                progress: CallProgress::Finished,
                outcome,
                ..Default::default()
            },
        )
        .await
    }

    /// Go `finishCall`: a call finished outside the journal is noted once.
    pub async fn finish_call(
        rec: Option<&Self>,
        ctx: &Context,
        call_id: &str,
        record: Box<dyn FnOnce() + Send>,
    ) {
        let Some(rec) = rec else {
            record();
            return;
        };
        if rec.call(call_id).progress == CallProgress::Finished {
            return;
        }
        let _ = rec
            .call_finished(ctx, call_id, CallOutcome::default(), Some(record))
            .await;
    }

    /// Go `settle`: a suspended run stays resumable, a finished or
    /// cancelled one is dropped, a failed one is kept for continuation.
    pub async fn settle(&self, ctx: &Context, suspended: bool) -> Result<()> {
        let cancelled = ctx.is_cancelled();
        let sid = self.sess.read().unwrap().id.clone();
        let res = if suspended {
            self.runs.suspend_run(&sid).await
        } else if self.failure().is_some() {
            return Ok(());
        } else if cancelled {
            self.runs.end_run(&sid).await
        } else {
            if let Some(lost) = self.transcript_lost() {
                return Err(err(lost));
            }
            return self.runs.end_run(&sid).await;
        };
        if let Err(e) = res {
            tracing::warn!(session_id = %sid, suspended, error = %e, "Failed to settle run record");
        }
        Ok(())
    }
}

/// Go `DurableRuntime`: a LocalRuntime whose runs can be continued.
#[derive(Clone)]
pub struct DurableRuntime {
    pub rt: LocalRuntime,
    runs: Arc<dyn RunStore>,
}

impl DurableRuntime {
    /// Go `NewDurableRuntime`.
    pub fn new(rt: LocalRuntime, runs: Arc<dyn RunStore>) -> Self {
        Self { rt, runs }
    }

    /// Go `ContinueStream`: restores a run left in progress and streams it.
    pub async fn continue_stream(
        &self,
        ctx: &Context,
        session_id: &str,
        opts: impl FnOnce(&mut Session),
    ) -> Result<(SharedSession, mpsc::UnboundedReceiver<Event>)> {
        let run = self
            .runs
            .resume_run(session_id)
            .await
            .map_err(|e| err(format!("continuing the run of session {session_id:?}: {e}")))?;
        let cp = read_checkpoint(&run).map_err(|e| {
            err(format!(
                "reading the run record of session {session_id:?}: {e}"
            ))
        })?;
        let sess = self.session_at(session_id, &cp).await?;
        if run.crashes >= MAX_RUN_CRASHES {
            return Err(self
                .give_up(
                    &sess,
                    err(format!(
                        "the run of session {session_id:?} died {} times in a row at the same step and was given up",
                        run.crashes
                    )),
                )
                .await);
        }
        let retry_of = cp.retry_of().to_string();
        let mut sess = sess;
        if !retry_of.is_empty() {
            sess.messages.retain(|i| {
                i.message
                    .as_ref()
                    .is_none_or(|m| m.message.message_id != retry_of)
            });
        }
        opts(&mut sess);
        if let Err(e) = self.restore_agent(&mut sess, &cp) {
            return Err(self
                .give_up(
                    &sess,
                    err(format!(
                        "the run of session {session_id:?} cannot be continued: {e}"
                    )),
                )
                .await);
        }
        let shared = sess.shared();
        let rx = self.rt.run_stream(ctx, shared.clone());
        Ok((shared, rx))
    }

    /// Go `DiscardRun`: drops a run left in progress, keeping its session.
    pub async fn discard_run(&self, session_id: &str) -> Result<()> {
        let run = self
            .runs
            .resume_run(session_id)
            .await
            .map_err(|e| err(format!("discarding the run of session {session_id:?}: {e}")))?;
        let Ok(cp) = read_checkpoint(&run) else {
            return self.runs.end_run(session_id).await;
        };
        let sess = self.session_at(session_id, &cp).await?;
        self.end_run(&sess).await
    }

    /// Go `sessionAt`: the stored session with the checkpoint's state.
    async fn session_at(&self, session_id: &str, cp: &Checkpoint) -> Result<Session> {
        let mut sess = self
            .rt
            .session_store()
            .get_session(session_id)
            .await
            .map_err(|e| err(format!("loading session {session_id:?}: {e}")))?;
        cp.session.restore(&mut sess);
        Ok(sess)
    }

    /// Go `giveUp`.
    async fn give_up(&self, sess: &Session, why: Error) -> Error {
        match self.end_run(sess).await {
            Ok(()) => why,
            Err(e) => err(format!("{why}\n{e}")),
        }
    }

    /// Go `endRun`.
    async fn end_run(&self, sess: &Session) -> Result<()> {
        self.rt
            .session_store()
            .update_session(sess)
            .await
            .map_err(|e| err(format!("storing session {:?}: {e}", sess.id)))?;
        self.runs.end_run(&sess.id).await.map_err(|e| {
            err(format!(
                "dropping the run record of session {:?}: {e}",
                sess.id
            ))
        })
    }

    /// Go `restoreAgent`: every agent the checkpoint names must still exist.
    fn restore_agent(&self, sess: &mut Session, cp: &Checkpoint) -> Result<()> {
        let state = &cp.agent;
        let mut needed = vec![
            state.pinned.as_str(),
            state.handoff.as_str(),
            state.route.as_str(),
        ];
        if let Some(a) = &cp.answer {
            needed.push(&a.agent);
        }
        for name in needed.into_iter().filter(|n| !n.is_empty()) {
            self.rt.team().agent(name)?;
        }
        sess.agent_name = state.pinned.clone();
        if state.pinned.is_empty() {
            self.rt
                .set_current_agent(&Context::background(), &state.current)?;
        }
        if state.handoffs {
            sess.allow_agent_handoffs = true;
            sess.try_agent_handoff(&state.handoff);
        }
        if state.routed {
            sess.set_routed();
            sess.set_route_agent(state.route.clone());
        }
        Ok(())
    }
}
