//! Port of `pkg/ahphost/chats/runner.go`.
//!
//! Go runs the worker on a goroutine fed by a slice of closures; the port
//! runs it on a tokio task fed by a queue of futures (futures are lazy, so
//! a queued future is Go's queued closure). The runner never calls the hub
//! while holding its own lock: the hub calls into it, under the hub lock,
//! to validate client actions.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use ruagent_core::tools::ToolCallResult;
use ruagent_core::Context;
use ruagent_runtime::runtime::{ElicitationAction, Event};
use ruagent_runtime::session;
use tokio::sync::{mpsc, watch, Notify};

use super::clienttools::ClientCalls;
use super::state::{chat_of, lock, ChatShared, SharedChat};
use super::{Conversation, Now};
use crate::ahphost::protocol::{Hub, Tx};
use crate::ahphost::translate::{self, Elicitation};
use crate::ahphost::types::{
    ActionType, ChatPendingMessageRemovedAction, ChatToolCallConfirmedAction, PendingMessageKind,
    SessionTitleChangedAction, StateAction, URI,
};

/// Go `errChatClosed`.
pub(crate) const ERR_CHAT_CLOSED: &str = "chat is closed";
/// Go `errSteerHandedIn`.
pub(crate) const ERR_STEER_HANDED_IN: &str = "the agent has already read this message";

/// Go `errorCodeModelSwitch`: fails a turn whose model could not be
/// switched to.
const ERROR_CODE_MODEL_SWITCH: &str = "model_switch_failed";

pub(crate) type EventStream = mpsc::UnboundedReceiver<Event>;
type StreamFn = Box<dyn FnOnce(Context) -> BoxFuture<'static, EventStream> + Send>;

/// Go `turnSpan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TurnSpan {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// Go `steer`.
#[derive(Clone)]
pub(crate) struct Steer {
    id: String,
    message: session::Message,
}

/// Go `turnRun`.
pub(crate) struct TurnRun {
    id: String,
    /// The turn's own lifetime, cancelled with it.
    ctx: Context,
    /// pending is the tool call the turn waits on a confirmation for.
    pending: Mutex<Option<PendingConfirmation>>,
    /// streaming marks a turn whose message is in the history: what is
    /// steered to it comes after.
    streaming: AtomicBool,
}

impl TurnRun {
    fn cancel(&self) {
        self.ctx.cancel.cancel();
    }
}

#[derive(Clone)]
struct PendingConfirmation {
    tool_call_id: String,
    tool_name: String,
}

#[derive(Default)]
pub(crate) struct RunnerInner {
    /// spans locate completed turns in the history.
    pub(crate) spans: HashMap<String, TurnSpan>,
    /// runs are the turns started and not yet finished, by ID.
    runs: HashMap<String, Arc<TurnRun>>,
    pub(crate) active: Option<Arc<TurnRun>>,
    /// steers were handed to the running turn and not read yet, in order;
    /// held ones wait for a turn to run.
    steers: Vec<Steer>,
    held: Vec<Steer>,
    pub(crate) inputs: HashMap<String, Elicitation>,
    /// callIDs maps the AHP IDs of the running turn's tool calls to the
    /// runtime's, which repeat within a turn.
    call_ids: HashMap<String, String>,
    queue: VecDeque<BoxFuture<'static, ()>>,
    closed: bool,
}

/// Go `chatRunner`: runs a chat's work against its agent. Turns, resumes
/// and truncations run in order on one worker, so a truncation lands
/// between the turns around it. Cancellations, confirmations, answers and
/// steering reach the running turn directly.
pub(crate) struct ChatRunner {
    /// ctx is the chat's lifetime, for what the runtime asks of it outside
    /// any turn.
    pub(crate) ctx: Context,
    pub(crate) uri: URI,
    /// state identifies the chat channel this runner serves: once disposed
    /// of, its URI may name another chat.
    state: SharedChat,
    pub(crate) session: URI,
    pub(crate) chat: Arc<dyn Conversation>,
    hub: Arc<Hub>,
    now: Now,
    /// idle runs after each turn, to start the next queued message.
    idle: Box<dyn Fn() + Send + Sync>,
    wake: Notify,
    stop: watch::Sender<bool>,
    pub(crate) inner: Mutex<RunnerInner>,
    /// clientCalls carries clients' results to the calls of their tools.
    pub(crate) client_calls: Arc<ClientCalls>,
}

impl ChatRunner {
    /// Go `newChatRunner`.
    pub(crate) fn new(
        ctx: Context,
        state: SharedChat,
        session_uri: URI,
        chat: Arc<dyn Conversation>,
        hub: Arc<Hub>,
        now: Now,
        idle: Box<dyn Fn() + Send + Sync>,
    ) -> Arc<Self> {
        let uri = lock(&state).resource.clone();
        let r = Arc::new(Self {
            ctx,
            uri,
            state,
            session: session_uri,
            chat,
            hub,
            now,
            idle,
            wake: Notify::new(),
            stop: watch::channel(false).0,
            inner: Mutex::new(RunnerInner::default()),
            client_calls: Arc::new(ClientCalls::default()),
        });
        let weak = Arc::downgrade(&r);
        r.chat.on_elicitation(Arc::new(move |e| {
            if let Some(r) = weak.upgrade() {
                r.on_elicitation(e);
            }
        }));
        tokio::spawn(r.clone().work());
        r
    }

    /// Go `work`: runs the queued work in order until the runner closes.
    async fn work(self: Arc<Self>) {
        loop {
            let op = {
                let mut inner = lock(&self.inner);
                match inner.queue.pop_front() {
                    Some(op) => Some(op),
                    None if inner.closed => break,
                    None => None,
                }
            };
            match op {
                Some(op) => op.await,
                None => self.wake.notified().await,
            }
        }
        let _ = self.stop.send(true);
    }

    /// Go `enqueue`: adds work after what is already queued.
    fn enqueue(&self, op: BoxFuture<'static, ()>) -> Result<(), String> {
        let mut inner = lock(&self.inner);
        if inner.closed {
            return Err(ERR_CHAT_CLOSED.to_string());
        }
        inner.queue.push_back(op);
        self.signal();
        Ok(())
    }

    fn signal(&self) {
        // notify_one keeps one permit, like Go's buffered wake channel.
        self.wake.notify_one();
    }

    /// Go `start`: runs a turn with a new user message, on model, or the
    /// agent's own model when it is empty — a selection lasts one turn.
    pub(crate) fn start(
        self: &Arc<Self>,
        ctx: &Context,
        turn_id: &str,
        prompt: session::Message,
        model: String,
        started_at: DateTime<Utc>,
    ) -> Result<(), String> {
        let run = self.new_run(ctx, turn_id);
        let r = self.clone();
        let chat = self.chat.clone();
        self.enqueue(Box::pin(async move {
            let stream: StreamFn = Box::new(move |ctx: Context| {
                Box::pin(async move {
                    if let Err(e) = chat.set_model(&ctx, &model).await {
                        // Not resumable: the prompt never reached the history.
                        return failed_turn(
                            ERROR_CODE_MODEL_SWITCH,
                            &format!("switch to model {model:?}: {e}"),
                        );
                    }
                    chat.run(&ctx, prompt)
                })
            });
            r.execute(run, started_at, false, stream).await;
        }))
    }

    /// Go `resume`: runs a failed turn again, on the history as it is.
    pub(crate) fn resume(self: &Arc<Self>, ctx: &Context, turn_id: &str) -> Result<(), String> {
        let run = self.new_run(ctx, turn_id);
        let r = self.clone();
        let chat = self.chat.clone();
        self.enqueue(Box::pin(async move {
            let started_at = (r.now)();
            let stream: StreamFn =
                Box::new(move |ctx: Context| Box::pin(async move { chat.r#continue(&ctx) }));
            r.execute(run, started_at, true, stream).await;
        }))
    }

    /// Go `newRun`: registers a run of a turn the chat state has started.
    /// A cancel or truncation applied before it was registered found no run
    /// to stop, so the run then checks that its turn is still the active
    /// one.
    fn new_run(&self, ctx: &Context, turn_id: &str) -> Arc<TurnRun> {
        let run = Arc::new(TurnRun {
            id: turn_id.to_string(),
            ctx: ctx.child(),
            pending: Mutex::new(None),
            streaming: AtomicBool::new(false),
        });
        lock(&self.inner)
            .runs
            .insert(turn_id.to_string(), run.clone());
        if !self.turn_active(turn_id) {
            run.cancel();
        }
        run
    }

    fn turn_active(&self, turn_id: &str) -> bool {
        self.hub.r#do(|tx| {
            self.channel(tx).is_some_and(|c| {
                lock(&c.state)
                    .active_turn
                    .as_ref()
                    .is_some_and(|t| t.id == turn_id)
            })
        })
    }

    /// Go `channel`: the chat channel of this runner, or None once disposed
    /// of.
    fn channel(&self, tx: &Tx<'_>) -> Option<Arc<ChatShared>> {
        chat_of(tx, &self.uri).filter(|c| Arc::ptr_eq(&c.state, &self.state))
    }

    /// Go `publish`: dispatches actions on the chat's channels while it has
    /// them.
    pub(crate) fn publish(&self, channel: &URI, actions: Vec<StateAction>) {
        if actions.is_empty() {
            return;
        }
        self.hub.r#do(|tx| {
            if self.channel(tx).is_none() {
                return;
            }
            for action in actions {
                tx.dispatch(channel.clone(), action);
            }
        });
    }

    /// Go `execute`.
    async fn execute(
        self: &Arc<Self>,
        run: Arc<TurnRun>,
        mut started_at: DateTime<Utc>,
        resuming: bool,
        stream: StreamFn,
    ) {
        // A resumed turn goes on from when it started, and what it used.
        let mut used = None;
        if resuming {
            self.hub.r#do(|tx| {
                if let Some(c) = self.channel(tx) {
                    let state = lock(&c.state);
                    if let Some(active) = state.active_turn.as_ref().filter(|t| t.id == run.id) {
                        if let Ok(t) = DateTime::parse_from_rfc3339(&active.started_at) {
                            started_at = t.with_timezone(&Utc);
                        }
                        used = active.usage.clone();
                    }
                }
            });
        }
        let mut tr = translate::Turn::new(&run.id, started_at, self.now.clone(), resuming);
        if let Some(used) = used {
            tr.carry_usage(used);
        }

        let mut start = self.chat.position();
        if let (Some(span), true) = (self.span(&run.id), resuming) {
            start = span.start;
        }
        // A turn cancelled before it ran is still a turn to truncate at: it
        // spans nothing.
        if !run.ctx.is_cancelled() {
            // Active before it streams: the agent may ask a question at once.
            self.activate(&run);
            let mut events = stream(run.ctx.clone()).await;
            self.begin(&run);
            while let Some(event) = events.recv().await {
                let actions = tr.translate(&event);
                // Before the actions are published: clients may answer at once.
                self.observe(&run, &event, &tr);
                self.publish(&self.uri, actions);
            }
        }
        let end = self.chat.position();
        lock(&self.inner)
            .spans
            .insert(run.id.clone(), TurnSpan { start, end });
        // A turn the client cancelled or truncated away has already ended:
        // these are no-ops then.
        let finish = tr.finish(run.ctx.is_cancelled());
        self.publish(&self.uri, finish);
        self.end(&run);
        run.cancel();
        (self.idle)();
    }

    /// Go `activate`: makes run the active turn, whose questions the chat
    /// shows.
    fn activate(&self, run: &Arc<TurnRun>) {
        lock(&self.inner).active = Some(run.clone());
    }

    /// Go `begin`: hands the active turn the held steers. The user message
    /// is in the history by now, so they follow it.
    fn begin(&self, run: &Arc<TurnRun>) {
        let mut inner = lock(&self.inner);
        run.streaming.store(true, Ordering::Release);
        let held = std::mem::take(&mut inner.held);
        for (i, s) in held.iter().enumerate() {
            if self.chat.steer(&run.ctx, &s.id, &s.message).is_err() {
                inner.held.extend_from_slice(&held[i..]);
                return;
            }
            inner.steers.push(s.clone());
        }
    }

    /// Go `end`: retires run. Steers it did not read wait for the next
    /// turn, and its unanswered questions are declined.
    fn end(&self, run: &Arc<TurnRun>) {
        let ctx = run.ctx.without_cancel();
        let inputs = {
            let mut inner = lock(&self.inner);
            // A resume may have registered the turn again already.
            if inner.runs.get(&run.id).is_some_and(|r| Arc::ptr_eq(r, run)) {
                inner.runs.remove(&run.id);
            }
            if inner.active.as_ref().is_some_and(|a| Arc::ptr_eq(a, run)) {
                inner.active = None;
                inner.call_ids.clear();
            }
            let steers = std::mem::take(&mut inner.steers);
            let mut unread: Vec<Steer> = steers
                .into_iter()
                .filter(|s| self.chat.cancel_steer(&ctx, &s.id))
                .collect();
            unread.append(&mut inner.held);
            inner.held = unread;
            std::mem::take(&mut inner.inputs)
        };
        for input in inputs.values() {
            let _ = self.chat.answer_elicitation(
                &ctx,
                &input.elicitation_id,
                ElicitationAction::Decline,
                None,
            );
        }
    }

    /// Go `observe`: handles what events mean beyond their chat actions.
    fn observe(&self, run: &TurnRun, event: &Event, tr: &translate::Turn) {
        match event {
            Event::PartialToolCall { ctx, tool_call, .. }
            | Event::ToolCall { ctx, tool_call, .. } => {
                self.map_call(tr, &ctx.agent_name, &tool_call.id);
            }
            Event::ToolCallConfirmation { ctx, tool_call, .. } => {
                self.map_call(tr, &ctx.agent_name, &tool_call.id);
                *lock(&run.pending) = Some(PendingConfirmation {
                    tool_call_id: tool_call.id.clone(),
                    tool_name: tool_call.function.name.clone(),
                });
            }
            Event::UserMessage { message, .. } => {
                if let Some(id) = self.read_steer(message) {
                    self.publish(
                        &self.uri,
                        vec![StateAction::ChatPendingMessageRemoved(
                            ChatPendingMessageRemovedAction {
                                r#type: ActionType::ChatPendingMessageRemoved,
                                kind: PendingMessageKind::Steering,
                                id,
                            },
                        )],
                    );
                }
            }
            Event::SessionTitle { title, .. } if !title.is_empty() => {
                self.publish(
                    &self.session,
                    vec![StateAction::SessionTitleChanged(
                        SessionTitleChangedAction {
                            r#type: ActionType::SessionTitleChanged,
                            title: title.clone(),
                        },
                    )],
                );
            }
            _ => {}
        }
    }

    /// Go `readSteer`: matches a message the agent read to the oldest
    /// unread steer — the runtime reads them in order.
    fn read_steer(&self, text: &str) -> Option<String> {
        let mut inner = lock(&self.inner);
        let first = inner.steers.first()?;
        // The runtime may end a steered message with a newline.
        let content = &first.message.message.content;
        if text != content && text != format!("{content}\n") {
            return None;
        }
        Some(inner.steers.remove(0).id)
    }

    fn span(&self, turn_id: &str) -> Option<TurnSpan> {
        lock(&self.inner).spans.get(turn_id).copied()
    }

    /// Go `cancel`: stops a turn, running or waiting to run.
    pub(crate) fn cancel(&self, turn_id: &str) {
        if let Some(run) = lock(&self.inner).runs.get(turn_id) {
            run.cancel();
        }
    }

    /// Go `truncate`: drops the history after turnID, or all of it. Every
    /// turn started before is stopped: the truncation drops them.
    pub(crate) fn truncate(self: &Arc<Self>, turn_id: Option<String>) -> Result<(), String> {
        for run in lock(&self.inner).runs.values() {
            run.cancel();
        }
        let r = self.clone();
        self.enqueue(Box::pin(async move {
            let mut position = 0;
            if let Some(turn_id) = &turn_id {
                let Some(span) = r.span(turn_id) else {
                    tracing::warn!(chat = %r.uri, turn_id = %turn_id, "Truncating an AHP chat at an unknown turn");
                    return;
                };
                position = span.end;
            }
            if let Err(e) = r.chat.truncate(position) {
                tracing::error!(chat = %r.uri, error = %e, "Failed to truncate AHP chat");
                return;
            }
            r.forget_spans_after(position);
        }))
    }

    /// Go `forgetSpansAfter`: drops the spans of the turns a truncation cut.
    fn forget_spans_after(&self, position: usize) {
        lock(&self.inner)
            .spans
            .retain(|_, span| span.end <= position);
    }

    /// Go `branchPoint`: where a fork or side chat of turnID copies the
    /// history up to — the end of a completed turn, or the current history
    /// of the running one.
    pub(crate) fn branch_point(&self, turn_id: &str) -> Option<usize> {
        if let Some(span) = self.span(turn_id) {
            return Some(span.end);
        }
        let running = lock(&self.inner)
            .active
            .as_ref()
            .is_some_and(|a| a.id == turn_id);
        running.then(|| self.chat.position())
    }

    /// Go `branch`: starts a conversation on this chat's history up to
    /// position. Spans of the turns it keeps come along.
    pub(crate) async fn branch(
        &self,
        ctx: &Context,
        position: usize,
        note: &str,
    ) -> anyhow::Result<(Arc<dyn Conversation>, HashMap<String, TurnSpan>)> {
        let chat = self.chat.branch(ctx, position, note).await?;
        let spans = lock(&self.inner)
            .spans
            .iter()
            .filter(|(_, span)| span.end <= position)
            .map(|(id, span)| (id.clone(), *span))
            .collect();
        Ok((chat, spans))
    }

    /// Go `mapCall`: records the AHP ID of an agent's invocation with a
    /// runtime call ID.
    fn map_call(&self, tr: &translate::Turn, agent: &str, runtime_id: &str) {
        if let Some(id) = tr.call_id(agent, runtime_id) {
            lock(&self.inner)
                .call_ids
                .insert(id, runtime_id.to_string());
        }
    }

    /// Go `runtimeCallID`: the runtime's ID of the call with an AHP ID.
    fn runtime_call_id(&self, id: &str) -> Option<String> {
        lock(&self.inner).call_ids.get(id).cloned()
    }

    /// Go `completeClientCall`: hands a client's result to the call of its
    /// tool.
    pub(crate) fn complete_client_call(&self, id: &str, result: ToolCallResult) {
        if let Some(runtime_id) = self.runtime_call_id(id) {
            self.client_calls.deliver(&runtime_id, result);
        }
    }

    /// Go `confirm`: answers the confirmation the turn waits for.
    pub(crate) fn confirm(&self, ctx: &Context, a: &ChatToolCallConfirmedAction) -> bool {
        let runtime_id = self.runtime_call_id(&a.tool_call_id).unwrap_or_default();
        let pending = {
            let inner = lock(&self.inner);
            let Some(run) = inner.active.as_ref().filter(|r| r.id == a.turn_id) else {
                return false;
            };
            let mut pending = lock(&run.pending);
            if pending
                .as_ref()
                .is_none_or(|p| p.tool_call_id != runtime_id)
            {
                return false;
            }
            pending.take()
        };
        let Some(pending) = pending else {
            return false;
        };
        self.chat
            .resume(ctx, translate::resume(a, &pending.tool_name));
        true
    }

    /// Go `steer`: hands a message to the running turn, or holds it for the
    /// next one.
    pub(crate) fn steer(&self, id: &str, message: session::Message) {
        let mut inner = lock(&self.inner);
        let s = Steer {
            id: id.to_string(),
            message,
        };
        if let Some(active) = inner.active.clone() {
            if active.streaming.load(Ordering::Acquire)
                && self.chat.steer(&active.ctx, id, &s.message).is_ok()
            {
                inner.steers.push(s);
                return;
            }
        }
        inner.held.push(s);
    }

    /// Go `withdrawSteer`: takes back a steered message, which fails once
    /// the agent has read it.
    pub(crate) fn withdraw_steer(&self, id: &str) -> Result<(), String> {
        let mut inner = lock(&self.inner);
        if let Some(i) = inner.held.iter().position(|s| s.id == id) {
            inner.held.remove(i);
            return Ok(());
        }
        if let Some(i) = inner.steers.iter().position(|s| s.id == id) {
            if !self.chat.cancel_steer(&self.ctx, id) {
                return Err(ERR_STEER_HANDED_IN.to_string());
            }
            inner.steers.remove(i);
        }
        // Never steered: queued, or already read.
        Ok(())
    }

    /// Go `close`: cancels every turn, waits for the worker, and releases
    /// the agent.
    pub(crate) async fn close(&self) {
        let mut stop = self.stop.subscribe();
        let first = {
            let mut inner = lock(&self.inner);
            let first = !inner.closed;
            if first {
                inner.closed = true;
                for run in inner.runs.values() {
                    run.cancel();
                }
                self.signal();
            }
            first
        };
        let _ = stop.wait_for(|stopped| *stopped).await;
        if !first {
            return;
        }
        if let Err(e) = self.chat.close(&self.ctx.without_cancel()).await {
            tracing::warn!(chat = %self.uri, error = %e, "Failed to close AHP chat runtime");
        }
    }
}

/// Go `failedTurn`: the stream of a turn that fails before it runs.
fn failed_turn(code: &str, message: &str) -> EventStream {
    let (tx, rx) = mpsc::unbounded_channel();
    let _ = tx.send(Event::error_for_session("", code, message));
    rx
}

/// Go `newTurnID`: names a turn the host starts.
pub(crate) fn new_turn_id() -> String {
    uuid::Uuid::new_v4().to_string()
}
