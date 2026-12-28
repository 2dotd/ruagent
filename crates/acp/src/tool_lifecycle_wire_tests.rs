//! Wire-side mirror of docker-agent `pkg/acp/tool_lifecycle.go`'s send half
//! (report/complete/interrupt) plus the lifecycle tests from
//! `tool_lifecycle_test.go` that need the wire: 9 ported 1:1, and
//! `TestToolLifecycleRuntimeRejectAndPolicyDeny` kept `#[ignore]`d because
//! it drives the unported `Agent.Prompt`/`runtime.New`/session-permission
//! layers. The production [`ToolCallTracker`] supplies the state decisions;
//! this layer builds the payloads via the `toolcall.rs` builders and writes
//! them to a [`CaptureWriter`] (Go `captureWriter`, runagent_test.go:411-441).
//!
//! Harness deviations (all observational-equivalence arguments inline):
//! - Go's event channel is unbuffered (each send waits for the loop); the
//!   `mpsc` channels here have capacity 1. The handoff still completes on
//!   send, the loop's processing order and the wire output are identical,
//!   and `quiesce()` (a 1ms virtual sleep) stands in for `synctest.Wait()`.
//! - Go's `<-ctx.Done()` / `ctx.Err()` checks mirror to
//!   [`CancellationToken`]s: the turn token (set by `Cancel`, checked by the
//!   loop) and the run token (cancelled by teardown, observed by the fake
//!   runtime — Go's runCtx is a child of the turn ctx, so `Cancel` cancels
//!   both).
//! - The 2s detached completion budget (tool_lifecycle.go:100-102) wraps a
//!   synchronous writer that never yields: it never fires, structurally like
//!   Go's `context.WithoutCancel`.
//! - The report Update path applies `WithUpdateRawInput` only when the
//!   fields carry a map; Go's `omitempty` also drops an *empty* map while
//!   the Rust wire emits `{}` — unasserted by any Go test.
//! - `ToolCallConfirmation`'s permission flow (agent.go:939-948 +
//!   `handleToolCallConfirmation`, agent.go:1034-1086) is mirrored by
//!   [`PermissionPeer`]: a typed callback replaces Go's JSON-RPC pipe (no
//!   test in this file asserts the permission envelope's wire shape), and
//!   the `fakeRuntime.Resume` recorder hangs on the harness (the runtime
//!   boundary) instead of a runtime interface. `traceMeta` is skipped and
//!   Go's `Selected == nil` error path is unrepresentable (the Rust enum
//!   always carries exactly one variant).
//! - The clean-run stop reason stands in for Go's `promptOutcome.result()`
//!   (pending with the Prompt layer).

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_core::tools::{Tool, ToolAnnotations, ToolCall, ToolCallResult};
use ruagent_runtime::runtime::event::{AgentContext, Event};
use ruagent_runtime::runtime::ResumeRequest;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::filesystem::join_paths;
use crate::sdk::helpers::{
    new_request_permission_outcome_cancelled, new_request_permission_outcome_selected,
    start_tool_call, text_block, tool_content, update_tool_call, with_start_content,
    with_start_kind, with_start_raw_output, with_start_status, with_update_content,
    with_update_kind, with_update_locations, with_update_raw_input, with_update_status,
    with_update_title, ToolCallUpdateOpt,
};
use crate::sdk::types_gen::{
    PermissionOption, PermissionOptionKind, RequestPermissionOutcome, RequestPermissionRequest,
    SessionToolCallUpdate, SessionUpdate, SessionUpdateToolCall, ToolKind,
};
use crate::tool_name::tool_name_meta;
use crate::toolcall::{
    build_plan_update_from_todos, build_tool_call_complete, build_tool_call_start,
    build_tool_call_update, determine_tool_kind, is_todo_tool,
};

/// Go `testSessionID` (the fixture sessions' ACP id).
const SESSION_ID: &str = "test-session";

// --- captureWriter -------------------------------------------------------

/// Go `captureWriter` (runagent_test.go:411-441): a goroutine-safe sink for
/// outbound session-update lines. `fail_on`, when set, receives the 1-based
/// write index and can inject write failures; the failed write still counts
/// (Go increments `writes` before calling `failOn`, runagent_test.go:422).
struct CaptureWriter {
    fail_on: Option<Box<dyn Fn(usize) -> io::Result<()> + Send + Sync>>,
    inner: Mutex<Inner>,
}

struct Inner {
    writes: usize,
    lines: Vec<String>,
}

impl CaptureWriter {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            fail_on: None,
            inner: Mutex::new(Inner {
                writes: 0,
                lines: Vec::new(),
            }),
        })
    }

    fn failing(fail_on: impl Fn(usize) -> io::Result<()> + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            fail_on: Some(Box::new(fail_on)),
            inner: Mutex::new(Inner {
                writes: 0,
                lines: Vec::new(),
            }),
        })
    }

    /// Go `Write`: count the attempt, consult `failOn`, then buffer the line.
    fn write(&self, line: &str) -> io::Result<()> {
        let mut inner = self.inner.lock().expect("capture writer lock");
        inner.writes += 1;
        if let Some(fail_on) = &self.fail_on {
            fail_on(inner.writes)?;
        }
        inner.lines.push(line.to_string());
        Ok(())
    }

    /// Go `lines()` (runagent_test.go:431-441): the non-blank buffered lines.
    fn lines(&self) -> Vec<String> {
        let inner = self.inner.lock().expect("capture writer lock");
        inner
            .lines
            .iter()
            .filter(|line| !line.trim().is_empty())
            .cloned()
            .collect()
    }

    /// Go `strings.Join(out.lines(), "\n")`.
    fn joined(&self) -> String {
        self.lines().join("\n")
    }

    fn writes(&self) -> usize {
        self.inner.lock().expect("capture writer lock").writes
    }
}

// --- permission peer -------------------------------------------------------

/// Go `peerResponder.respond`'s typed form
/// (`func(acpsdk.RequestPermissionRequest) any`, runagent_test.go:455): the
/// peer-side handler for `session/request_permission` requests.
type PermissionResponder =
    Box<dyn Fn(&RequestPermissionRequest) -> RequestPermissionOutcome + Send + Sync>;

/// Go `peerResponder`'s permission half (runagent_test.go:447-537): records
/// every `session/request_permission` request and answers it with `respond`.
/// `respond: None` leaves the peer idle and answers with an error (Go's
/// `newRunAgentFixture` installs a nil `respond`; the request then fails the
/// turn). Deviation: Go decodes the wire JSON off the connection's pipe and
/// re-encodes the reply; this mirror passes typed
/// [`RequestPermissionRequest`]s / [`RequestPermissionOutcome`]s directly
/// (module docs).
struct PermissionPeer {
    respond: Option<PermissionResponder>,
    requests: Mutex<Vec<RequestPermissionRequest>>,
}

impl PermissionPeer {
    /// Go `peerResponder.Write`'s permission branch: record the request,
    /// then answer it (runagent_test.go:505-521).
    fn handle(
        &self,
        request: RequestPermissionRequest,
    ) -> Result<RequestPermissionOutcome, String> {
        let Some(respond) = &self.respond else {
            return Err(
                "peer cannot answer JSON-RPC request \"session/request_permission\"".to_string(),
            );
        };
        self.requests
            .lock()
            .expect("permission peer lock")
            .push(request.clone());
        Ok(respond(&request))
    }

    /// Go `recordedRequests` (runagent_test.go:531-537).
    fn recorded(&self) -> Vec<RequestPermissionRequest> {
        self.requests.lock().expect("permission peer lock").clone()
    }
}

// --- wire-side tracker mirror ---------------------------------------------

/// The wire half of Go `toolCallTracker` (tool_lifecycle.go:31-132) plus
/// `Agent.sendUpdate` (agent.go:860-873). Go's `*Agent`/`*Session`
/// dependencies (session workspace snapshots, usage recording) are out of
/// this slice's scope; the working directory is the fixture's (empty unless
/// a test sets it). The `ToolCallConfirmation` permission flow (Go's
/// `Agent.handleToolCallConfirmation`) is mirrored by [`PermissionPeer`] +
/// [`WireHarness::confirm`].
struct WireHarness {
    tracker: ToolCallTracker,
    out: Arc<CaptureWriter>,
    working_dir: String,
    permission: PermissionPeer,
    /// Go `fakeRuntime.Resume`'s recorder (runagent_test.go:82-88): the
    /// confirmation flow's resume requests land here. Deviation: Go hangs
    /// the recorder on the runtime interface; the harness is the runtime
    /// boundary here (module docs).
    resume: Mutex<Vec<ResumeRequest>>,
}

impl WireHarness {
    fn new(out: Arc<CaptureWriter>) -> Self {
        Self {
            tracker: ToolCallTracker::new(),
            out,
            working_dir: String::new(),
            permission: PermissionPeer {
                respond: None,
                requests: Mutex::new(Vec::new()),
            },
            resume: Mutex::new(Vec::new()),
        }
    }

    /// Go `newRunAgentFixtureWithPermissions` (runagent_test.go:578-606):
    /// installs `respond` as the peer-side handler for
    /// `session/request_permission` requests.
    fn with_permissions(
        out: Arc<CaptureWriter>,
        respond: impl Fn(&RequestPermissionRequest) -> RequestPermissionOutcome + Send + Sync + 'static,
    ) -> Self {
        Self {
            permission: PermissionPeer {
                respond: Some(Box::new(respond)),
                requests: Mutex::new(Vec::new()),
            },
            ..Self::new(out)
        }
    }

    fn record_resume(&self, request: ResumeRequest) {
        self.resume.lock().expect("resume lock").push(request);
    }

    /// Go `fakeRuntime.resumeRequests` (runagent_test.go:90-95).
    fn resume_requests(&self) -> Vec<ResumeRequest> {
        self.resume.lock().expect("resume lock").clone()
    }

    /// Go `Agent.sendUpdate`: one line-delimited `session/update`
    /// notification per call.
    fn send_update(&self, update: &SessionUpdate) -> io::Result<()> {
        let mut notification = serde_json::Map::new();
        notification.insert("sessionId".into(), Value::String(SESSION_ID.into()));
        let update = serde_json::to_value(update)
            .map_err(|err| io::Error::other(format!("marshal session update: {err}")))?;
        notification.insert("update".into(), update);
        self.out.write(&Value::Object(notification).to_string())
    }

    /// Go `report` (tool_lifecycle.go:31-66): the production tracker makes
    /// the state decision; this mirror rewrites the call ID (Go's
    /// `call.ID = string(state.id)`, tool_lifecycle.go:47), builds the wire
    /// payload, sends it, and commits the state only after a successful
    /// send (tool_lifecycle.go:61-64).
    fn report(
        &mut self,
        agent_name: &str,
        call: &ToolCall,
        definition: &Tool,
        status: &ToolCallStatus,
    ) -> Result<ToolCallState, String> {
        let report = self
            .tracker
            .report(agent_name, &call.id, &call.function.name, status)?;
        let (state, is_update) = match report {
            // Go returns before the ID rewrite and any wire activity
            // (tool_lifecycle.go:37-40).
            Report::ReuseRejected(state) => return Ok(state),
            Report::Update(state) => (state, true),
            Report::Start(state) => (state, false),
        };
        let mut wire_call = call.clone();
        wire_call.id = state.id.clone();
        let update = if is_update {
            // Go tool_lifecycle.go:50-56: rebuild via UpdateToolCall opts
            // from the buildToolCallUpdate fields.
            let fields = build_tool_call_update(&wire_call, definition, status, &self.working_dir);
            let title = fields.title.expect("builder sets title");
            let kind = fields.kind.expect("builder sets kind");
            let mut opts: Vec<ToolCallUpdateOpt> = vec![
                Box::new(move |tu: &mut SessionToolCallUpdate| {
                    tu.meta = fields.meta.clone();
                }),
                with_update_title(title),
                with_update_kind(kind),
                with_update_status(status.clone()),
            ];
            // Go's WithUpdateRawInput(nil) leaves the field nil (omitted);
            // the Rust opt takes a Value, so it is applied only when set.
            if let Some(raw_input) = fields.raw_input {
                opts.push(with_update_raw_input(raw_input));
            }
            opts.push(with_update_locations(fields.locations));
            update_tool_call(state.id.clone(), opts)
        } else {
            // Go tool_lifecycle.go:57-60: start, then overwrite the status.
            let mut update = build_tool_call_start(&wire_call, definition, &self.working_dir);
            if let SessionUpdate::ToolCall(tc) = &mut update {
                tc.status = status.clone();
            }
            update
        };
        self.send_update(&update).map_err(|err| err.to_string())?;
        self.tracker.commit(agent_name, &call.id, state.clone());
        Ok(state)
    }

    /// Go agent.go:939-948 + `handleToolCallConfirmation`
    /// (agent.go:1034-1086): report the confirmation as `Pending`, run the
    /// permission round-trip, record the runtime's resume request, and
    /// return the rejection flag the caller stores on the state
    /// (`state.rejected = rejected`, agent.go:945).
    fn confirm(
        &mut self,
        agent_name: &str,
        call: &ToolCall,
        definition: &Tool,
    ) -> Result<bool, String> {
        let state = self.report(agent_name, call, definition, &ToolCallStatus::pending())?;
        // Go: buildToolCallUpdate(e.ToolCall, e.ToolDefinition, Pending,
        // workingDir), then .ToolCallId = the tracker-issued id.
        let mut tool_call = build_tool_call_update(
            call,
            definition,
            &ToolCallStatus::pending(),
            &self.working_dir,
        );
        tool_call.tool_call_id = state.id.clone();
        let request = RequestPermissionRequest {
            // Go sets Meta: traceMeta(ctx, nil) — tracing is pending.
            meta: None,
            options: vec![
                PermissionOption {
                    meta: None,
                    kind: PermissionOptionKind::allow_once(),
                    name: "Allow this action".to_string(),
                    option_id: "allow".to_string(),
                },
                PermissionOption {
                    meta: None,
                    kind: PermissionOptionKind::allow_always(),
                    name: "Always allow this tool for this session".to_string(),
                    option_id: "allow-always".to_string(),
                },
                PermissionOption {
                    meta: None,
                    kind: PermissionOptionKind::reject_once(),
                    name: "Skip this action".to_string(),
                    option_id: "reject".to_string(),
                },
            ],
            session_id: SESSION_ID.to_string(),
            tool_call,
        };
        let outcome = match self.permission.handle(request) {
            Ok(outcome) => outcome,
            Err(err) => {
                // Go: `state.rejected = rejected` runs before the error
                // check (agent.go:944-947), and `rejected` is false on the
                // error paths.
                self.tracker.mark_rejected(agent_name, &call.id, false);
                return Err(err);
            }
        };
        let rejected = match outcome {
            // Go: Cancelled → Resume(Reject), rejected.
            RequestPermissionOutcome::Cancelled(_) => {
                self.record_resume(ResumeRequest::reject(""));
                true
            }
            // Go's `Selected == nil` error ("unexpected permission outcome")
            // is unrepresentable: the Rust enum always carries one variant.
            RequestPermissionOutcome::Selected(selected) => match selected.option_id.as_str() {
                "allow" => {
                    self.record_resume(ResumeRequest::approve());
                    false
                }
                "allow-always" => {
                    self.record_resume(ResumeRequest::approve_tool(call.function.name.clone()));
                    false
                }
                "reject" => {
                    self.record_resume(ResumeRequest::reject(""));
                    true
                }
                other => {
                    self.tracker.mark_rejected(agent_name, &call.id, false);
                    return Err(format!("unexpected permission option: {other}"));
                }
            },
        };
        // Go: state.rejected = rejected (agent.go:945) — by key; the state
        // is tracked here (report committed it after the successful send).
        self.tracker.mark_rejected(agent_name, &call.id, rejected);
        Ok(rejected)
    }

    /// Go `complete` (tool_lifecycle.go:68-103). The tracker removes the
    /// entry before the wire send ("never retry a terminal write: a writer
    /// error can mean partial delivery", tool_lifecycle.go:98-99); the send
    /// runs under the detached 2s budget (module docs: structural here).
    async fn complete(&mut self, event: &Event) -> Result<(), String> {
        let (agent_name, tool_call_id, definition, response, result) = match event {
            Event::ToolCallResponse {
                ctx,
                tool_call_id,
                tool_definition,
                response,
                result,
                ..
            } => (
                ctx.agent_name.clone(),
                tool_call_id.clone(),
                tool_definition.clone(),
                response.clone(),
                result.clone(),
            ),
            _ => return Err("expected a tool call response event".to_string()),
        };
        let complete = self.tracker.complete(
            &agent_name,
            &tool_call_id,
            &definition.name,
            &definition.annotations.title,
        )?;
        let fields = build_tool_call_complete(
            &complete.tool_call_id,
            &complete.tool_name,
            &response,
            result.as_ref(),
        );
        let update = match complete.start {
            None => fields,
            // Go tool_lifecycle.go:83-97: an untracked completion wraps the
            // built fields in a START with the fallback-chain title.
            Some(start) => {
                let SessionUpdate::ToolCallUpdate(tu) = &fields else {
                    unreachable!("build_tool_call_complete returns an update");
                };
                let status = tu.status.clone().unwrap_or_default();
                let content = tu.content.clone();
                let raw_output = tu.raw_output.clone();
                let tool_name = complete.tool_name.clone();
                let opts: Vec<crate::sdk::helpers::ToolCallStartOpt> = vec![
                    Box::new(move |tc: &mut SessionUpdateToolCall| {
                        tc.meta = tool_name_meta(&tool_name);
                    }),
                    with_start_kind(determine_tool_kind(&definition.name, &definition)),
                    with_start_status(status),
                    with_start_content(content),
                ];
                let mut opts = opts;
                if let Some(raw_output) = raw_output {
                    opts.push(with_start_raw_output(raw_output));
                }
                start_tool_call(complete.tool_call_id.clone(), start.title, opts)
            }
        };
        // Go: sendCtx = WithoutCancel(ctx) + 2s (tool_lifecycle.go:100-102).
        match tokio::time::timeout(Duration::from_secs(2), async { self.send_update(&update) })
            .await
        {
            Ok(result) => result.map_err(|err| err.to_string()),
            Err(_) => Err("context deadline exceeded".to_string()),
        }
    }

    /// Go `interrupt` (tool_lifecycle.go:113-132), mirrored entry by entry
    /// rather than via the production [`ToolCallTracker::interrupt`] action
    /// list: Go re-enters `complete` for retained results (the entry is
    /// still tracked, so the wire shape is an UPDATE, not a fresh START),
    /// and deletes each Fail entry only after its send succeeds. Entries are
    /// visited in (agent, id) order — Go's map iteration order is random and
    /// unobserved by its tests (same deviation as the production port).
    async fn interrupt(&mut self) -> Result<(), String> {
        let mut keys: Vec<ToolCallKey> = self.tracker.active.keys().cloned().collect();
        keys.sort_by(|a, b| (&a.agent, &a.id).cmp(&(&b.agent, &b.id)));
        for key in keys {
            let Some(state) = self.tracker.active.get(&key).cloned() else {
                continue;
            };
            if let Some(result) = state.result.clone() {
                self.complete(&result).await?;
                continue;
            }
            let tool_name = state.name.clone();
            let opts: Vec<ToolCallUpdateOpt> = vec![
                Box::new(move |tu: &mut SessionToolCallUpdate| {
                    tu.meta = tool_name_meta(&tool_name);
                }),
                with_update_status(ToolCallStatus::failed()),
                with_update_content(vec![tool_content(text_block(INTERRUPTED_BEFORE_RESULT))]),
            ];
            let update = update_tool_call(state.id.clone(), opts);
            self.send_update(&update).map_err(|err| err.to_string())?;
            // Go deletes after the successful send (tool_lifecycle.go:129).
            self.tracker.active.remove(&key);
        }
        Ok(())
    }
}

// --- mini runAgent / Prompt ------------------------------------------------

/// Go `runAgent`'s error surface, reduced to what these tests observe:
/// cancellation and wire/report errors. Go also maps stop reasons through
/// `promptOutcome`, which stays pending with the Prompt layer.
#[derive(Debug)]
enum RunError {
    /// Go's `context.Canceled` (loop cancel check / post-range ctx.Err()).
    Cancelled,
    /// A report/complete/send error propagated from the loop arms.
    Wire(String),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Cancelled => f.write_str("context canceled"),
            RunError::Wire(err) => f.write_str(err),
        }
    }
}

/// Go `runAgent` (agent.go:876-1031) reduced to the event arms these tests
/// exercise: `ToolCallConfirmation` → report(Pending) + the permission
/// round-trip (agent.go:939-948), `ToolCall` → report(InProgress),
/// `ToolCallResponse` → complete + the todo plan-update arm
/// (agent.go:955-966). `PartialToolCall`/`ToolCallOutput` have no arm (the
/// visibility test asserts they stay invisible). Teardown mirrors
/// agent.go:892-907: cancel, drain while retaining results, interrupt under
/// the detached 2s budget, and overwrite the error only when the loop left
/// none and the turn context is still live. (Go also calls
/// `retainUsage`/`refreshConfiguration` in the drain — out of scope.)
async fn run_agent(
    mut events: mpsc::Receiver<Event>,
    harness: &mut WireHarness,
    turn_token: &CancellationToken,
    run_token: CancellationToken,
) -> Result<(), RunError> {
    let mut ret_err: Option<RunError> = None;
    loop {
        let event = match events.recv().await {
            Some(event) => event,
            // Go's `range` ends when the channel closes.
            None => break,
        };
        // Go agent.go:915-918: the cancel check runs on event receipt.
        if turn_token.is_cancelled() {
            harness.tracker.retain_result(&event);
            ret_err = Some(RunError::Cancelled);
            break;
        }
        match &event {
            Event::ToolCallConfirmation {
                ctx,
                tool_call,
                tool_definition,
                ..
            } => {
                // Go agent.go:939-948: report as Pending, then the permission
                // round-trip; the rejection flag rides on the tracked state.
                if let Err(err) = harness.confirm(&ctx.agent_name, tool_call, tool_definition) {
                    ret_err = Some(RunError::Wire(err));
                    break;
                }
            }
            Event::ToolCall {
                ctx,
                tool_call,
                tool_definition,
            } => {
                if let Err(err) = harness.report(
                    &ctx.agent_name,
                    tool_call,
                    tool_definition,
                    &ToolCallStatus::in_progress(),
                ) {
                    ret_err = Some(RunError::Wire(err));
                    break;
                }
            }
            Event::ToolCallResponse {
                tool_definition,
                result,
                ..
            } => {
                if let Err(err) = harness.complete(&event).await {
                    ret_err = Some(RunError::Wire(err));
                    break;
                }
                // Go agent.go:960-966: todo plan updates ride the response.
                if is_todo_tool(&tool_definition.name) {
                    if let Some(meta) = result.as_ref().and_then(|result| result.meta.as_ref()) {
                        if let Some(plan) = build_plan_update_from_todos(meta) {
                            if let Err(err) = harness.send_update(&plan) {
                                ret_err = Some(RunError::Wire(err.to_string()));
                                break;
                            }
                        }
                    }
                }
            }
            // Go's switch has no arm for these (agent.go:921-1024).
            _ => {}
        }
    }
    // Go agent.go:1027-1029: after the range ends, ctx.Err() decides.
    if ret_err.is_none() && turn_token.is_cancelled() {
        ret_err = Some(RunError::Cancelled);
    }
    // Teardown (Go agent.go:892-907).
    run_token.cancel();
    while let Some(event) = events.recv().await {
        harness.tracker.retain_result(&event);
    }
    let update_err = match tokio::time::timeout(Duration::from_secs(2), harness.interrupt()).await {
        Ok(result) => result.err(),
        Err(_) => Some("context deadline exceeded".to_string()),
    };
    // Go agent.go:904-906: the error is overwritten only when the loop left
    // none and the turn context is still live.
    if ret_err.is_none() && !turn_token.is_cancelled() {
        ret_err = update_err.map(RunError::Wire);
    }
    match ret_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Go `promptResult` (runagent_test.go:384-387).
struct PromptResult {
    stop_reason: Option<String>,
    err: Option<String>,
}

/// Go `promptAsync` (runagent_test.go:389-396) plus the `Prompt`→`runTurn`
/// result mapping (agent.go:829-858): a cancelled turn returns
/// `{StopReason: cancelled}` with no error regardless of the run's error;
/// otherwise errors pass through. The clean-run stop reason stands in for
/// Go's `promptOutcome.result()` (module docs).
async fn run_prompt(
    events: mpsc::Receiver<Event>,
    mut harness: WireHarness,
    turn_token: CancellationToken,
    run_token: CancellationToken,
) -> PromptResult {
    let run = run_agent(events, &mut harness, &turn_token, run_token).await;
    if turn_token.is_cancelled() {
        return PromptResult {
            stop_reason: Some("cancelled".into()),
            err: None,
        };
    }
    match run {
        Ok(()) => PromptResult {
            stop_reason: Some("end_turn".into()),
            err: None,
        },
        Err(err) => PromptResult {
            stop_reason: None,
            err: Some(err.to_string()),
        },
    }
}

// --- fake runtimes ----------------------------------------------------------

fn shell_tool() -> Tool {
    Tool {
        name: "shell".into(),
        ..Default::default()
    }
}

/// Go's `synctest.Wait()`: let every runnable task reach a blocking point.
/// Under `start_paused` the 1ms sleep advances virtual time instantly.
async fn quiesce() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

/// Go `fakeRuntime` (runagent_test.go:46): a fixed event list. Go sends on
/// an unbuffered channel (each send waits for the loop); the capacity-1
/// channel here is observationally equivalent (module docs).
fn spawn_fake_runtime(events: Vec<Event>) -> mpsc::Receiver<Event> {
    let (events_tx, events_rx) = mpsc::channel(1);
    tokio::spawn(async move {
        for event in events {
            let _ = events_tx.send(event).await;
        }
    });
    events_rx
}

/// Go `lateToolResultRuntime` (tool_lifecycle_test.go:182-204): emits a
/// start, waits for the test to release a late response, then waits for
/// finish before closing the event channel.
struct LateToolResultRuntime {
    started: oneshot::Receiver<()>,
    result_ready: oneshot::Sender<()>,
    result_sent: oneshot::Receiver<()>,
    finish: oneshot::Sender<()>,
}

impl LateToolResultRuntime {
    fn spawn() -> (Self, mpsc::Receiver<Event>) {
        let (events_tx, events_rx) = mpsc::channel(1);
        let (started_tx, started) = oneshot::channel();
        let (result_ready_tx, result_ready_rx) = oneshot::channel();
        let (result_sent_tx, result_sent) = oneshot::channel();
        let (finish_tx, finish_rx) = oneshot::channel();
        tokio::spawn(async move {
            let call = ToolCall::function("call", "shell", "{}");
            let _ = events_tx
                .send(Event::tool_call(call, shell_tool(), "root"))
                .await;
            let _ = started_tx.send(());
            let _ = result_ready_rx.await; // Go: <-r.resultReady
            let response = Event::tool_call_response(
                "call",
                shell_tool(),
                Some(ToolCallResult::success("actual result")),
                "actual result",
                "root",
            );
            let _ = events_tx.send(response).await;
            let _ = result_sent_tx.send(());
            let _ = finish_rx.await; // Go: <-r.finish
                                     // Go's `defer close(events)` drops events_tx here.
        });
        (
            Self {
                started,
                result_ready: result_ready_tx,
                result_sent,
                finish: finish_tx,
            },
            events_rx,
        )
    }
}

/// Go `interruptedToolRuntime` (tool_lifecycle_test.go:272-294): emits a
/// start, optionally a zero-value response, then waits for the run
/// cancellation and the test's release before closing the event channel.
struct InterruptedToolRuntime {
    started: oneshot::Receiver<()>,
    release: oneshot::Sender<()>,
}

fn spawn_interrupted_runtime(
    fail: bool,
    run_token: CancellationToken,
) -> (InterruptedToolRuntime, mpsc::Receiver<Event>) {
    let (events_tx, events_rx) = mpsc::channel(1);
    let (started_tx, started) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    tokio::spawn(async move {
        let call = ToolCall::function("call", "shell", "{}");
        let _ = events_tx
            .send(Event::tool_call(call, shell_tool(), "root"))
            .await;
        let _ = started_tx.send(());
        if fail {
            // Go: `events <- &runtime.ToolCallResponseEvent{}` — the zero
            // value, whose empty tool call ID fails `complete`.
            let zero = Event::ToolCallResponse {
                ctx: AgentContext::new(""),
                tool_call_id: String::new(),
                tool_definition: Tool::default(),
                response: String::new(),
                result: None,
            };
            let _ = events_tx.send(zero).await;
        }
        let _ = run_token.cancelled().await; // Go: <-ctx.Done()
        let _ = release_rx.await; // Go: <-r.release
                                  // Go's `defer close(events)` drops events_tx here.
    });
    (
        InterruptedToolRuntime {
            started,
            release: release_tx,
        },
        events_rx,
    )
}

/// Go `toolUpdates` (tool_lifecycle_test.go:24-32): keep only the
/// tool_call / tool_call_update notifications.
fn tool_updates(out: &CaptureWriter) -> Vec<Value> {
    out.lines()
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|msg| {
            let update = msg.get("update")?;
            let kind = update.get("sessionUpdate")?.as_str()?;
            (kind == "tool_call" || kind == "tool_call_update").then(|| update.clone())
        })
        .collect()
}

// --- ports of tool_lifecycle_test.go ---------------------------------------

#[tokio::test(start_paused = true)]
async fn canceled_prompt_preserves_late_tool_result_after_slow_drain() {
    // Go TestCanceledPromptPreservesLateToolResultAfterSlowDrain
    // (tool_lifecycle_test.go:206-228): the late response is retained at the
    // loop's cancel check, the slow teardown drains past the 3s mark, and
    // interrupt completes the retained result instead of failing the call.
    let (rt, events) = LateToolResultRuntime::spawn();
    let out = CaptureWriter::new();
    let harness = WireHarness::new(out.clone());
    let turn_token = CancellationToken::new();
    let run_token = CancellationToken::new();
    let done = tokio::spawn(run_prompt(
        events,
        harness,
        turn_token.clone(),
        run_token.clone(),
    ));

    // Go: <-rt.started; synctest.Wait()
    rt.started.await.expect("runtime started");
    quiesce().await;
    // Go: a.Cancel(...) — the turn context cancels; runCtx is its child.
    turn_token.cancel();
    run_token.cancel();
    // Go: close(rt.resultReady)
    assert!(rt.result_ready.send(()).is_ok(), "result ready receiver");
    // Go: <-rt.resultSent
    rt.result_sent.await.expect("result sent");
    // Go: time.Sleep(3s) — runtime teardown may outlive the final-
    // notification attempt budget; virtual time advances instantly.
    tokio::time::sleep(Duration::from_secs(3)).await;
    // Go: close(rt.finish)
    assert!(rt.finish.send(()).is_ok(), "finish receiver");

    let result = done.await.expect("prompt task");
    assert!(
        result.err.is_none(),
        "cancelled prompt returns no error: {:?}",
        result.err
    );
    assert_eq!(result.stop_reason.as_deref(), Some("cancelled"));
    let wire = out.joined();
    assert!(wire.contains("\"status\":\"completed\""), "{wire}");
    assert!(wire.contains("actual result"), "{wire}");
    assert!(!wire.contains("interrupted"), "{wire}");
}

#[tokio::test(start_paused = true)]
async fn tool_completion_survives_cancellation_before_send() {
    // Go TestToolCompletionSurvivesCancellationBeforeSend
    // (tool_lifecycle_test.go:230-248): a cancelled context cannot suppress
    // the completion — Go's send runs under context.WithoutCancel.
    let out = CaptureWriter::new();
    let mut harness = WireHarness::new(out.clone());
    let call = ToolCall::function("call", "shell", "{}");
    let tool = shell_tool();
    harness
        .report("root", &call, &tool, &ToolCallStatus::in_progress())
        .expect("report succeeds");
    // Go: ctx, cancel := context.WithCancel(t.Context()); cancel(). The
    // harness send is structurally detached (module docs), so the cancelled
    // token below cannot reach the wire — the scenario is inert by
    // construction, exactly as WithoutCancel makes it in Go.
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let response = Event::tool_call_response(
        "call",
        shell_tool(),
        Some(ToolCallResult::success("actual result")),
        "actual result",
        "root",
    );
    harness
        .complete(&response)
        .await
        .expect("complete survives cancellation");
    let updates = tool_updates(&out);
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[1]["status"], "completed");
    assert!(harness.tracker.active.is_empty());
}

#[tokio::test(start_paused = true)]
async fn tool_completion_write_failure_is_not_retried() {
    // Go TestToolCompletionWriteFailureIsNotRetried
    // (tool_lifecycle_test.go:250-270): the entry is deleted BEFORE the
    // send, so a failed terminal write is never retried and interrupt has
    // nothing left to close.
    let out = CaptureWriter::failing(|n| {
        if n == 2 {
            Err(io::Error::other("io: read/write on closed pipe"))
        } else {
            Ok(())
        }
    });
    let mut harness = WireHarness::new(out.clone());
    let call = ToolCall::function("call", "shell", "{}");
    let tool = shell_tool();
    harness
        .report("root", &call, &tool, &ToolCallStatus::in_progress())
        .expect("report succeeds");
    let response = Event::tool_call_response(
        "call",
        shell_tool(),
        Some(ToolCallResult::success("done")),
        "done",
        "root",
    );
    assert!(harness.complete(&response).await.is_err());
    // Go: require.NoError(t, tracker.interrupt(...)) — the failed completion
    // already deleted its entry.
    harness
        .interrupt()
        .await
        .expect("interrupt finds nothing to close");
    assert_eq!(out.writes(), 2);
}

#[tokio::test(start_paused = true)]
async fn interrupted_tool_without_result_closes_after_drain() {
    // Go TestInterruptedToolWithoutResultClosesAfterDrain
    // (tool_lifecycle_test.go:296-339), both subtests: "cancellation" and
    // "handler error". The prompt must not return before the runtime
    // teardown; the close-out is a Failed update carrying the
    // INTERRUPTED_BEFORE_RESULT text.
    for failure in [false, true] {
        let turn_token = CancellationToken::new();
        let run_token = CancellationToken::new();
        let (rt, events) = spawn_interrupted_runtime(failure, run_token.clone());
        let out = CaptureWriter::new();
        let harness = WireHarness::new(out.clone());
        let (result_tx, mut result_rx) = oneshot::channel();
        let turn_for_task = turn_token.clone();
        let run_for_task = run_token.clone();
        let done = tokio::spawn(async move {
            let result = run_prompt(events, harness, turn_for_task, run_for_task).await;
            let _ = result_tx.send(result);
        });

        // Go: <-rt.started; synctest.Wait()
        rt.started.await.expect("runtime started");
        quiesce().await;
        if !failure {
            // Go: a.Cancel(...) — the turn context cancels; runCtx is its
            // child, so the runtime's <-ctx.Done() also fires.
            turn_token.cancel();
            run_token.cancel();
        }
        quiesce().await;
        // Go: select { case <-done: t.Fatal(...); default: } — the prompt
        // must not return before runtime teardown.
        assert!(
            result_rx.try_recv().is_err(),
            "prompt returned before runtime teardown"
        );
        let wire = out.joined();
        assert!(!wire.contains("\"status\":\"failed\""), "{wire}");
        // Go: close(rt.release)
        assert!(rt.release.send(()).is_ok(), "release receiver");
        let result = result_rx.await.expect("prompt result");
        if failure {
            assert_eq!(result.err.as_deref(), Some(TOOL_CALL_ID_REQUIRED));
        } else {
            assert!(result.err.is_none(), "{:?}", result.err);
            assert_eq!(result.stop_reason.as_deref(), Some("cancelled"));
        }
        let updates = tool_updates(&out);
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0]["status"], "in_progress");
        assert_eq!(updates[0]["toolCallId"], updates[1]["toolCallId"]);
        assert_eq!(updates[1]["status"], "failed");
        assert!(
            updates[1]["content"][0]["content"]["text"]
                .as_str()
                .unwrap_or_default()
                .contains("side effects may have occurred"),
            "{updates:#?}"
        );
        done.await.expect("prompt task");
    }
}

#[tokio::test(start_paused = true)]
async fn tool_lifecycle_repeated_start_updates_existing_call() {
    // Go TestToolLifecycleRepeatedStartUpdatesExistingCall
    // (tool_lifecycle_test.go:357-378): a repeated start updates the
    // existing call (same tracker ID), the completion carries the
    // transformed response (never the private result), and the runtime
    // events keep their original IDs.
    let tool = shell_tool();
    let start_event = Event::tool_call(
        ToolCall::function("call", "shell", "{}"),
        tool.clone(),
        "root",
    );
    let response_event = Event::tool_call_response(
        "call",
        tool,
        Some(ToolCallResult::success("private result")),
        "transformed result",
        "root",
    );
    // Go asserts the runtime events keep their original IDs after the run
    // (tool_lifecycle_test.go:375-376). The port's report takes IDs by
    // &str, so no-mutation is structural: the clones below feed the runtime
    // and the originals carry the assertions.
    let events = spawn_fake_runtime(vec![
        start_event.clone(),
        start_event.clone(),
        response_event.clone(),
    ]);
    let out = CaptureWriter::new();
    let mut harness = WireHarness::new(out.clone());
    let turn_token = CancellationToken::new();
    let run_token = CancellationToken::new();
    run_agent(events, &mut harness, &turn_token, run_token)
        .await
        .expect("runAgent succeeds");

    let updates = tool_updates(&out);
    assert_eq!(updates.len(), 3);
    assert_eq!(updates[0]["toolCallId"], updates[1]["toolCallId"]);
    assert_eq!(updates[0]["toolCallId"], updates[2]["toolCallId"]);
    assert_eq!(updates[1]["status"], "in_progress");
    assert_eq!(
        updates[2]["rawOutput"],
        json!({ "content": "transformed result" })
    );
    assert!(!out.joined().contains("private result"));
    let Event::ToolCall { tool_call, .. } = &start_event else {
        panic!("tool call event");
    };
    assert_eq!(tool_call.id, "call");
    let Event::ToolCallResponse { tool_call_id, .. } = &response_event else {
        panic!("response event");
    };
    assert_eq!(tool_call_id, "call");
}

#[tokio::test(start_paused = true)]
async fn tool_lifecycle_does_not_expose_partial_arguments_or_output() {
    // Go TestToolLifecycleDoesNotExposePartialArgumentsOrOutput
    // (tool_lifecycle_test.go:341-355): partial tool calls and unbuffered
    // tool output have no wire arms — neither reaches the client.
    let call = ToolCall::function("call", "shell", r#"{"secret":"partial"#);
    let events = spawn_fake_runtime(vec![
        Event::partial_tool_call(call.clone(), shell_tool(), "root"),
        // Go runtime.ToolCallOutput — the variant has no constructor here.
        Event::ToolCallOutput {
            ctx: AgentContext::new("root"),
            tool_call_id: "call".into(),
            tool_definition: shell_tool(),
            output: "unbuffered-secret".into(),
        },
    ]);
    let out = CaptureWriter::new();
    let mut harness = WireHarness::new(out.clone());
    let turn_token = CancellationToken::new();
    let run_token = CancellationToken::new();
    run_agent(events, &mut harness, &turn_token, run_token)
        .await
        .expect("runAgent succeeds");
    assert!(tool_updates(&out).is_empty());
    assert!(!out.joined().contains("secret"));
}

#[tokio::test(start_paused = true)]
async fn tool_lifecycle_pending_running_completion() {
    // Go TestToolLifecyclePendingRunningCompletion
    // (tool_lifecycle_test.go:34-72): the confirmation (Pending), the
    // changed-arguments start (InProgress), and the completion share one
    // tracker ID; the permission request carries the pending update's
    // ID/kind/rawInput, and the running update carries the changed
    // arguments with locations joined to the workspace dir.
    let wd = tempfile::tempdir().expect("temp dir");
    let wd_path = wd.path().to_string_lossy().into_owned();
    let call = ToolCall::function("runtime-id", "edit_file", r#"{"file":"before.txt"}"#);
    let mut changed = call.clone();
    changed.function.arguments = r#"{"file":"after.txt"}"#.to_string();
    let tool = Tool {
        name: "edit_file".to_string(),
        annotations: ToolAnnotations {
            title: "Edit".to_string(),
            destructive_hint: Some(true),
            ..Default::default()
        },
        ..Default::default()
    };
    let events = spawn_fake_runtime(vec![
        Event::tool_call_confirmation(call.clone(), tool.clone(), "root"),
        Event::tool_call(changed.clone(), tool.clone(), "root"),
        Event::tool_call_response(
            "runtime-id",
            tool.clone(),
            Some(ToolCallResult::success("done")),
            "done",
            "root",
        ),
    ]);
    let out = CaptureWriter::new();
    let mut harness = WireHarness::with_permissions(out.clone(), |_| {
        // Go: permissionSelected("allow")
        new_request_permission_outcome_selected("allow")
    });
    // Go: f.sess.workingDir = wd
    harness.working_dir = wd_path.clone();
    let turn_token = CancellationToken::new();
    let run_token = CancellationToken::new();
    run_agent(events, &mut harness, &turn_token, run_token)
        .await
        .expect("runAgent succeeds");

    let updates = tool_updates(&out);
    assert_eq!(updates.len(), 3);
    assert_eq!(updates[0]["status"], "pending");
    assert_eq!(updates[1]["status"], "in_progress");
    assert_eq!(updates[2]["status"], "completed");
    let id = updates[0]["toolCallId"].clone();
    assert_eq!(updates[1]["toolCallId"], id);
    assert_eq!(updates[2]["toolCallId"], id);
    // Go: req := f.peer.recordedRequests()[0]
    let requests = harness.permission.recorded();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(
        request.tool_call.tool_call_id,
        id.as_str().expect("tool call id")
    );
    // Go: acpsdk.ToolKindEdit on the pending start, the request, and the
    // running update.
    assert_eq!(updates[0]["kind"], "edit");
    assert_eq!(request.tool_call.kind, Some(ToolKind::edit()));
    assert_eq!(updates[1]["kind"], "edit");
    assert_eq!(updates[0]["rawInput"], json!({ "file": "before.txt" }));
    assert_eq!(
        request.tool_call.raw_input,
        Some(json!({ "file": "before.txt" }))
    );
    assert_eq!(updates[1]["rawInput"], json!({ "file": "after.txt" }));
    // Go: filepath.Join(wd, "after.txt")
    assert_eq!(
        updates[1]["locations"][0]["path"],
        join_paths(&[wd_path.as_str(), "after.txt"])
    );
}

#[tokio::test(start_paused = true)]
async fn tool_lifecycle_suppresses_rejected_synthetic_start() {
    // Go TestToolLifecycleSuppressesRejectedSyntheticStart
    // (tool_lifecycle_test.go:74-102), both subtests: after a "reject" or
    // "cancelled" permission outcome, the runtime's synthetic start is
    // suppressed (no wire update), the failed response closes the call as
    // Failed on the pending call's ID, and exactly one Reject resume
    // request reaches the runtime.
    for outcome in ["reject", "cancelled"] {
        let call = ToolCall::function("nested", "shell", r#"{"cmd":"never execute"}"#);
        let tool = shell_tool();
        let events = spawn_fake_runtime(vec![
            Event::tool_call_confirmation(call.clone(), tool.clone(), "root"),
            Event::tool_call(call.clone(), tool.clone(), "root"),
            Event::tool_call_response(
                "nested",
                tool.clone(),
                Some(ToolCallResult::error("rejected")),
                "rejected",
                "root",
            ),
        ]);
        let out = CaptureWriter::new();
        let mut harness = WireHarness::with_permissions(out.clone(), move |_| {
            if outcome == "cancelled" {
                // Go: map[string]any{"outcome": {"outcome": "cancelled"}}
                new_request_permission_outcome_cancelled()
            } else {
                // Go: permissionSelected("reject")
                new_request_permission_outcome_selected("reject")
            }
        });
        let turn_token = CancellationToken::new();
        let run_token = CancellationToken::new();
        run_agent(events, &mut harness, &turn_token, run_token)
            .await
            .expect("runAgent succeeds");

        let updates = tool_updates(&out);
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0]["status"], "pending");
        assert_eq!(updates[1]["status"], "failed");
        assert_eq!(updates[0]["toolCallId"], updates[1]["toolCallId"]);
        // Go: rt.resumeRequests() == []runtime.ResumeRequest{{Type:
        // runtime.ResumeTypeReject}} — one Reject with the zero reason, for
        // both the reject and the cancelled outcome.
        assert_eq!(harness.resume_requests(), vec![ResumeRequest::reject("")]);
    }
}

#[tokio::test(start_paused = true)]
async fn tool_lifecycle_scopes_and_reuses_runtime_ids() {
    // Go TestToolLifecycleScopesAndReusesRuntimeIDs
    // (tool_lifecycle_test.go:104-131): tracker IDs are scoped per
    // (agent, runtime id) — "root" and "worker" reporting the same runtime
    // ID get different wire IDs; a freed key re-allocates ("reused"); and a
    // second runAgent gets fresh IDs (one tracker per run, agent.go:889).
    let start = |agent: &str| {
        Event::tool_call(
            ToolCall::function("same", "shell", "{}"),
            shell_tool(),
            agent,
        )
    };
    let response = |result: &str, agent: &str| {
        Event::tool_call_response(
            "same",
            shell_tool(),
            Some(ToolCallResult::success(result)),
            result,
            agent,
        )
    };
    // Go's fakeRuntime replays the same events on every RunStream call.
    let events = vec![
        start("root"),
        start("worker"),
        response("worker", "worker"),
        response("root", "root"),
        start("root"),
        response("reused", "root"),
    ];
    let out = CaptureWriter::new();
    // Go: f.runAgent(...) twice on the same fixture — a fresh
    // toolCallTracker per run, one shared captureWriter.
    let mut first = WireHarness::new(out.clone());
    let turn_token = CancellationToken::new();
    let run_token = CancellationToken::new();
    run_agent(
        spawn_fake_runtime(events.clone()),
        &mut first,
        &turn_token,
        run_token,
    )
    .await
    .expect("first runAgent succeeds");
    let mut second = WireHarness::new(out.clone());
    let turn_token = CancellationToken::new();
    let run_token = CancellationToken::new();
    run_agent(
        spawn_fake_runtime(events),
        &mut second,
        &turn_token,
        run_token,
    )
    .await
    .expect("second runAgent succeeds");

    let all = tool_updates(&out);
    assert_eq!(all.len(), 12);
    let root = &all[0]["toolCallId"];
    let worker = &all[1]["toolCallId"];
    let reused = &all[4]["toolCallId"];
    assert_ne!(root, worker);
    assert_ne!(root, reused);
    assert_ne!(worker, reused);
    assert_eq!(all[2]["toolCallId"], *worker);
    assert_eq!(all[3]["toolCallId"], *root);
    assert_eq!(all[5]["toolCallId"], *reused);
    // Go: all[6] — the second run's first start gets a fresh ID.
    assert_ne!(root, &all[6]["toolCallId"]);
}

/// Go TestToolLifecycleRuntimeRejectAndPolicyDeny
/// (tool_lifecycle_test.go:133-180): drives the real Agent.Prompt layer
/// across four modes — "allow" (3 updates: InProgress → Completed, the tool
/// handler executes), "reject" (2 updates, the second Failed), and
/// "policy deny"/"unavailable" (1 Pending update with nil RawInput, the
/// handler never executes) — asserting stop reason `end_turn`, the "Done"
/// assistant message, and `executed == (mode == "allow")`.
///
/// Every dependency lives outside this crate's slice: `agent.New` with a
/// model provider (`elicitationTestProvider`), `runtime.New` + `team.New`,
/// tool `Handler` execution, `session.SafetyPolicyStrict` + the permission
/// deny list, and `Agent.Prompt`/`promptOutcome` stop reasons. The harness
/// here mirrors `runAgent` only.
#[tokio::test(start_paused = true)]
#[ignore = "needs Agent.Prompt + runtime.New + session safety-policy/permission-deny layer (unported)"]
async fn tool_lifecycle_runtime_reject_and_policy_deny() {
    for mode in ["allow", "reject", "policy deny", "unavailable"] {
        // Go (tool_lifecycle_test.go:138-161): build the "change" tool with
        // a Handler that sets `executed`, wire the elicitation provider +
        // agent + runtime, set SafetyPolicyStrict (plus Deny: ["change"]
        // for "policy deny"), then f.agent.Prompt(ctx, promptRequest("do work")).
        todo!("mode {mode}: needs Agent.Prompt + runtime.New + session safety-policy/permission-deny layer");
    }
}
