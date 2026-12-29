//! Test harness ported from docker-agent `pkg/runtime/toolexec`:
//! `helpers_test.go` (`stubHookDispatcher`, `approvalRecord`,
//! `newDenyChecker`), the `captureEmitter` of `dispatcher_test.go` and the
//! `execHookDispatcher` / `phaseRecorder` / test builtins of
//! `tool_phases_test.go`.
//!
//! The lane tests drive the dispatcher through a real
//! `ruagent_hooks::Executor` so they exercise the executor's aggregation
//! (fail-closed, most-restrictive verdict, pipeline rewrites) instead of
//! canned results. No hooks configured for the event → `None` and, unlike
//! the runtime adapter (which fails closed on dispatch errors for blocking
//! events), a dispatch error → `None`.
//!
//! Go's `NotifyApprovalDecision` is a separate method on the hook
//! dispatcher; here the dispatcher reports it as the
//! `on_tool_approval_decision` event, so the fakes record it and never
//! forward it (Go never dispatches that event either).

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_config::latest::HookMatcherConfigs;
use ruagent_core::Context;
use ruagent_core::tools::{ConfirmedExec, ConfirmedRun, Tool, ToolCall, ToolCallResult};
use ruagent_hooks::types::{HookSpecificOutput, Output as HOutput};
use ruagent_hooks::{
    DECISION_BLOCK_VALUE, Decision as HDecision, EventType, Executor, Hook, Input as HInput,
    MatcherConfig, Registry, builtin_fn, builtin_hook,
};
use ruagent_support::safety;
use ruagent_tools::permissions::Checker as RulesChecker;
use serde_json::{Map, Value, json};

use super::*;
use crate::agent::Agent;
use crate::runtime::hooks;
use crate::runtime::hooks_executor::{from_hooks_result, to_hooks_input};
use crate::session::{
    Message as SessionMessage, PermissionsConfig, SafetyPolicy, Session, SharedSession,
};
use crate::testutil::FnHandler;

// --- captureEmitter -------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputRecord {
    pub tool_call_id: String,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseRecord {
    pub tool_call_id: String,
    pub output: String,
    pub is_error: bool,
}

#[derive(Debug, Clone)]
pub struct HookBlockRecord {
    pub tool_call: ToolCall,
    pub message: String,
}

/// Go `captureEmitter`: records every event the dispatcher emits, in
/// order. `confirmed` signals when a confirmation event lands so
/// cancellation tests don't need to busy-wait.
#[derive(Default)]
pub struct CaptureEmitter {
    calls: StdMutex<Vec<ToolCall>>,
    outputs: StdMutex<Vec<OutputRecord>>,
    responses: StdMutex<Vec<ResponseRecord>>,
    /// Go `metaEmitter.result`: the last tool results as emitted.
    results: StdMutex<Vec<ToolCallResult>>,
    confirmations: StdMutex<Vec<ToolCall>>,
    confirmation_meta: StdMutex<Vec<BTreeMap<String, String>>>,
    hook_blocks: StdMutex<Vec<HookBlockRecord>>,
    messages: StdMutex<Vec<SessionMessage>>,
    confirmed: StdMutex<Option<tokio::sync::watch::Sender<bool>>>,
}

impl CaptureEmitter {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Go `e.confirmed = make(chan struct{})`: arms the signal and returns
    /// a receiver that resolves after the first confirmation event.
    pub fn arm_confirmed(self: &Arc<Self>) -> tokio::sync::watch::Receiver<bool> {
        let (tx, rx) = tokio::sync::watch::channel(false);
        *self.confirmed.lock().unwrap() = Some(tx);
        rx
    }

    pub fn calls(&self) -> Vec<ToolCall> {
        self.calls.lock().unwrap().clone()
    }
    pub fn outputs(&self) -> Vec<OutputRecord> {
        self.outputs.lock().unwrap().clone()
    }
    pub fn responses(&self) -> Vec<ResponseRecord> {
        self.responses.lock().unwrap().clone()
    }
    /// Go `metaEmitter.result`, every `EmitToolCallResponse` payload in
    /// order (documents and metadata included).
    pub fn results(&self) -> Vec<ToolCallResult> {
        self.results.lock().unwrap().clone()
    }
    pub fn confirmations(&self) -> Vec<ToolCall> {
        self.confirmations.lock().unwrap().clone()
    }
    pub fn confirmation_meta(&self) -> Vec<BTreeMap<String, String>> {
        self.confirmation_meta.lock().unwrap().clone()
    }
    pub fn hook_blocks(&self) -> Vec<HookBlockRecord> {
        self.hook_blocks.lock().unwrap().clone()
    }
    pub fn messages(&self) -> Vec<SessionMessage> {
        self.messages.lock().unwrap().clone()
    }
}

#[async_trait]
impl Emitter for CaptureEmitter {
    fn emit(&self, e: Event) {
        match e {
            Event::ToolCall { tool_call, .. } => self.calls.lock().unwrap().push(tool_call),
            Event::ToolCallOutput {
                tool_call_id,
                output,
                ..
            } => self.outputs.lock().unwrap().push(OutputRecord {
                tool_call_id,
                output,
            }),
            Event::ToolCallResponse {
                tool_call_id,
                response,
                result,
                ..
            } => {
                let is_error = result.as_ref().is_some_and(|r| r.is_error);
                self.responses.lock().unwrap().push(ResponseRecord {
                    tool_call_id,
                    output: response,
                    is_error,
                });
                if let Some(r) = result {
                    self.results.lock().unwrap().push(r);
                }
            }
            Event::ToolCallConfirmation {
                tool_call,
                metadata,
                ..
            } => {
                self.confirmations.lock().unwrap().push(tool_call);
                self.confirmation_meta.lock().unwrap().push(metadata);
                if let Some(tx) = self.confirmed.lock().unwrap().as_ref() {
                    let _ = tx.send(true);
                }
            }
            Event::HookBlocked {
                tool_call, message, ..
            } => self
                .hook_blocks
                .lock()
                .unwrap()
                .push(HookBlockRecord { tool_call, message }),
            _ => {}
        }
    }

    async fn add_message(&self, _: &Context, sess: &SharedSession, msg: SessionMessage, _: &str) {
        sess.write().unwrap().add_message(msg.clone());
        self.messages.lock().unwrap().push(msg);
    }
}

// --- stubHookDispatcher ---------------------------------------------------

/// Go `approvalRecord`: one NotifyApprovalDecision call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRecord {
    pub decision: String,
    pub source: String,
}

#[derive(Default)]
pub struct StubState {
    pub on: HashMap<String, hooks::HookResult>,
    pub last_post_tool_input: Option<hooks::Input>,
    pub last_transform_input: Option<hooks::Input>,
    /// Every event the dispatcher asked us to fire, in order.
    pub dispatched: Vec<String>,
    pub approvals: Vec<ApprovalRecord>,
}

/// Go `stubHookDispatcher`: canned verdicts per event.
#[derive(Default)]
pub struct StubHookDispatcher {
    pub state: StdMutex<StubState>,
}

impl StubHookDispatcher {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// One canned verdict: `on: map[EventType]*Result{event: result}`.
    pub fn on(event: &str, r: hooks::HookResult) -> Arc<Self> {
        let s = Self::new();
        s.state.lock().unwrap().on.insert(event.to_string(), r);
        s
    }

    pub fn approvals(&self) -> Vec<ApprovalRecord> {
        self.state.lock().unwrap().approvals.clone()
    }
    pub fn dispatched(&self) -> Vec<String> {
        self.state.lock().unwrap().dispatched.clone()
    }
    pub fn count(&self, event: &str) -> usize {
        self.dispatched()
            .iter()
            .filter(|e| e.as_str() == event)
            .count()
    }
    pub fn last_post_tool_input(&self) -> Option<hooks::Input> {
        self.state.lock().unwrap().last_post_tool_input.clone()
    }
    pub fn last_transform_input(&self) -> Option<hooks::Input> {
        self.state.lock().unwrap().last_transform_input.clone()
    }
}

/// Shared `Dispatch` bookkeeping of both stubs. Returns true for the
/// approval notification (recorded only — Go never dispatches that event);
/// everything else is appended to `dispatched`, and the post_tool_use /
/// tool_response_transform inputs are kept for the tests.
fn record_dispatched(state: &StdMutex<StubState>, event: &str, input: &hooks::Input) -> bool {
    let mut s = state.lock().unwrap();
    if event == hooks::EVENT_ON_TOOL_APPROVAL_DECISION {
        s.approvals.push(ApprovalRecord {
            decision: input.decision.clone(),
            source: input.decision_source.clone(),
        });
        return true;
    }
    s.dispatched.push(event.to_string());
    if event == hooks::EVENT_POST_TOOL_USE {
        s.last_post_tool_input = Some(input.clone());
    }
    if event == hooks::EVENT_TOOL_RESPONSE_TRANSFORM {
        s.last_transform_input = Some(input.clone());
    }
    false
}

#[async_trait]
impl HookDispatcher for StubHookDispatcher {
    async fn dispatch(
        &self,
        _: &Context,
        _: &Agent,
        event: &str,
        input: hooks::Input,
    ) -> Option<hooks::HookResult> {
        if record_dispatched(&self.state, event, &input) {
            return None;
        }
        self.state.lock().unwrap().on.get(event).cloned()
    }
}

// --- execHookDispatcher ---------------------------------------------------

/// Go `execHookDispatcher`: drives the dispatcher through a real hooks
/// executor so the tests exercise its aggregation.
pub struct ExecHookDispatcher {
    pub stub: StubHookDispatcher,
    pub exec: Executor,
    /// The executor's working directory (Go `t.TempDir()`); held only so
    /// the directory outlives the executor.
    #[allow(dead_code)]
    pub dir: tempfile::TempDir,
}

impl ExecHookDispatcher {
    pub fn approvals(&self) -> Vec<ApprovalRecord> {
        self.stub.approvals()
    }
    pub fn count(&self, event: &str) -> usize {
        self.stub.count(event)
    }
}

#[async_trait]
impl HookDispatcher for ExecHookDispatcher {
    async fn dispatch(
        &self,
        ctx: &Context,
        _: &Agent,
        event: &str,
        input: hooks::Input,
    ) -> Option<hooks::HookResult> {
        if record_dispatched(&self.stub.state, event, &input) {
            return None;
        }
        let ev = EventType::new(event);
        if !self.exec.has(&ev) {
            return None;
        }
        let mut hin = to_hooks_input(event, input);
        match self.exec.dispatch(ctx, &ev, &mut hin).await {
            Ok(r) => Some(from_hooks_result(r)),
            Err(_) => None,
        }
    }
}

// --- phaseRecorder + test builtins ------------------------------------------

/// Go `phaseRecorder`: what each builtin saw, keyed by the public event
/// name the executor hands to handlers.
#[derive(Default)]
pub struct PhaseRecorder {
    inputs: StdMutex<HashMap<String, Vec<Map<String, Value>>>>,
}

impl PhaseRecorder {
    fn record(&self, input: &HInput) {
        self.inputs
            .lock()
            .unwrap()
            .entry(input.hook_event_name.as_str().to_string())
            .or_default()
            .push(input.tool_input.clone());
    }
    pub fn seen(&self, event: &str) -> Vec<Map<String, Value>> {
        self.inputs
            .lock()
            .unwrap()
            .get(event)
            .cloned()
            .unwrap_or_default()
    }
    pub fn count(&self, event: &str) -> usize {
        self.seen(event).len()
    }
    pub fn cmds(&self, event: &str) -> Vec<String> {
        self.seen(event)
            .iter()
            .map(|i| {
                i.get("cmd")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            })
            .collect()
    }
}

/// Builtin names registered by [`new_phase_hooks`]. Each records its input.
pub const B_REWRITE: &str = "rewrite";
/// verdict <decision> <reason> [k=v ...]: a permission_decision plus metadata.
pub const B_VERDICT: &str = "verdict";
/// block <reason>: generic decision="block".
pub const B_BLOCK: &str = "block";
/// crash: handler error.
pub const B_CRASH: &str = "crash";
/// verdict_when <substring> <decision> <reason>: verdict iff cmd contains substring.
pub const B_VERDICT_WHEN: &str = "verdict_when";
/// permit: permission_request allow.
pub const B_PERMIT: &str = "permit";

fn specific(hso: HookSpecificOutput) -> HOutput {
    HOutput {
        hook_specific_output: Some(hso),
        ..Default::default()
    }
}

/// Go `newPhaseHooks`: registers the six test builtins and builds an
/// executor over `cfg`.
pub fn new_phase_hooks(
    cfg: &ruagent_hooks::Config,
) -> (Arc<ExecHookDispatcher>, Arc<PhaseRecorder>) {
    let rec = Arc::new(PhaseRecorder::default());
    let reg = Registry::new();

    let r = rec.clone();
    reg.register_builtin(
        B_REWRITE,
        builtin_fn(move |_, input, args| {
            let r = r.clone();
            async move {
                r.record(&input);
                let mut updated = Map::new();
                updated.insert(args[0].clone(), Value::String(args[1].clone()));
                Ok(Some(specific(HookSpecificOutput {
                    updated_input: Some(updated),
                    ..Default::default()
                })))
            }
        }),
    )
    .unwrap();

    let r = rec.clone();
    reg.register_builtin(
        B_VERDICT,
        builtin_fn(move |_, input, args| {
            let r = r.clone();
            async move {
                r.record(&input);
                let mut meta: HashMap<String, String> = HashMap::new();
                for kv in &args[2..] {
                    if let Some((k, v)) = kv.split_once('=') {
                        meta.insert(k.to_string(), v.to_string());
                    }
                }
                Ok(Some(specific(HookSpecificOutput {
                    permission_decision: HDecision::new(args[0].clone()),
                    permission_decision_reason: args[1].clone(),
                    metadata: (!meta.is_empty()).then_some(meta),
                    ..Default::default()
                })))
            }
        }),
    )
    .unwrap();

    let r = rec.clone();
    reg.register_builtin(
        B_BLOCK,
        builtin_fn(move |_, input, args| {
            let r = r.clone();
            async move {
                r.record(&input);
                Ok(Some(HOutput {
                    decision: DECISION_BLOCK_VALUE.into(),
                    reason: args[0].clone(),
                    ..Default::default()
                }))
            }
        }),
    )
    .unwrap();

    let r = rec.clone();
    reg.register_builtin(
        B_CRASH,
        builtin_fn(move |_, input, _args| {
            let r = r.clone();
            async move {
                r.record(&input);
                Err(anyhow::anyhow!("boom"))
            }
        }),
    )
    .unwrap();

    let r = rec.clone();
    reg.register_builtin(
        B_VERDICT_WHEN,
        builtin_fn(move |_, input, args| {
            let r = r.clone();
            async move {
                r.record(&input);
                let cmd = input
                    .tool_input
                    .get("cmd")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !cmd.contains(&args[0]) {
                    return Ok(None);
                }
                Ok(Some(specific(HookSpecificOutput {
                    permission_decision: HDecision::new(args[1].clone()),
                    permission_decision_reason: args[2].clone(),
                    ..Default::default()
                })))
            }
        }),
    )
    .unwrap();

    let r = rec.clone();
    reg.register_builtin(
        B_PERMIT,
        builtin_fn(move |_, input, _args| {
            let r = r.clone();
            async move {
                r.record(&input);
                Ok(Some(specific(HookSpecificOutput {
                    permission_decision: HDecision::ALLOW,
                    ..Default::default()
                })))
            }
        }),
    )
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let exec = Executor::with_registry(
        Some(cfg),
        dir.path().to_str().unwrap(),
        None,
        Some(Arc::new(reg)),
    );
    (
        Arc::new(ExecHookDispatcher {
            stub: StubHookDispatcher::default(),
            exec,
            dir,
        }),
        rec,
    )
}

// --- hook/config helpers ---------------------------------------------------

/// Go `&execHookDispatcher{exec: hooks.NewExecutorWithRegistry(cfg, dir,
/// nil, reg)}`: an executor over a registry the test populates itself
/// (stock builtins, test builtins, …).
pub fn new_exec_hooks(
    cfg: Option<ruagent_hooks::Config>,
    register: impl FnOnce(&Registry),
) -> Arc<ExecHookDispatcher> {
    let reg = Registry::new();
    register(&reg);
    let dir = tempfile::tempdir().unwrap();
    let exec = Executor::with_registry(
        cfg.as_ref(),
        dir.path().to_str().unwrap(),
        None,
        Some(Arc::new(reg)),
    );
    Arc::new(ExecHookDispatcher {
        stub: StubHookDispatcher::default(),
        exec,
        dir,
    })
}

/// Go `hook(name, args...)`: a builtin hook with a 5s timeout.
pub fn hook(name: &str, args: &[&str]) -> Hook {
    let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    Hook {
        timeout: 5,
        ..builtin_hook(name, &owned)
    }
}

pub fn match_all(hs: Vec<Hook>) -> HookMatcherConfigs {
    HookMatcherConfigs(vec![MatcherConfig {
        matcher: "*".into(),
        hooks: hs.into(),
        ..Default::default()
    }])
}

pub fn preempt_yolo(hs: Vec<Hook>) -> HookMatcherConfigs {
    HookMatcherConfigs(vec![MatcherConfig {
        matcher: "*".into(),
        hooks: hs.into(),
        preempt_yolo: Some(true),
    }])
}

// --- tools, calls, rules ---------------------------------------------------

pub const TEST_AGENT_NAME: &str = "test";

/// Go `shellTool`: records the arguments the handler actually receives.
pub fn shell_tool(got: &Arc<StdMutex<Vec<String>>>) -> Tool {
    let got = got.clone();
    let h = FnHandler::new(move |tc: &ToolCall| {
        got.lock().unwrap().push(tc.function.arguments.clone());
        Ok(ToolCallResult::success("ok"))
    });
    Tool {
        name: safety::SHELL_TOOL_NAME.into(),
        category: "shell".into(),
        handler: Some(h),
        ..Default::default()
    }
}

/// Go `neverRun`: the handler must never be reached.
pub fn never_run() -> Tool {
    let h = FnHandler::new(|_: &ToolCall| panic!("tool must not run"));
    Tool {
        name: safety::SHELL_TOOL_NAME.into(),
        category: "shell".into(),
        handler: Some(h),
        ..Default::default()
    }
}

pub fn shell_call(id: &str, cmd: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        function: ruagent_core::tools::FunctionCall {
            name: safety::SHELL_TOOL_NAME.into(),
            arguments: format!(r#"{{"cmd":"{cmd}"}}"#),
        },
        ..Default::default()
    }
}

/// Go `teamRules`: the team-tier checker built from allow/deny rules.
pub fn team_rules(allow: &[&str], deny: &[&str]) -> Vec<NamedChecker> {
    team_checkers(allow, &[], deny)
}

/// The team-tier checker (`permissions.NewCheckerFromRules`, source
/// "permissions configuration").
pub fn team_checkers(allow: &[&str], ask: &[&str], deny: &[&str]) -> Vec<NamedChecker> {
    let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect();
    vec![NamedChecker {
        checker: Arc::new(ConfigChecker(RulesChecker::from_rules(
            v(allow),
            v(ask),
            v(deny),
        ))),
        source: "permissions configuration".into(),
        tier: Tier::Team,
    }]
}

/// Go `newDenyChecker`: denies the given tool name, ignores the rest.
pub fn new_deny_checker(tool_name: &str) -> NamedChecker {
    let mut cfg = PermissionsConfig::default();
    cfg.deny.push(tool_name.into());
    NamedChecker {
        checker: Arc::new(ConfigChecker::new(&cfg)),
        source: "test policy".into(),
        tier: Tier::Session,
    }
}

/// Go `newDispatcher`.
pub fn new_dispatcher(
    hd: Option<Arc<dyn HookDispatcher>>,
    resume: Arc<ResumeChannel>,
) -> Dispatcher {
    Dispatcher {
        agent: Agent::new(TEST_AGENT_NAME, "test agent"),
        emitter: CaptureEmitter::new(),
        hooks: hd,
        permissions: Vec::new(),
        approval: None,
        handlers: HashMap::new(),
        resume,
        prepare_confirmation: None,
        todo_lists: None,
        todo_order: Default::default(),
        append_thought: None,
        recall: None,
    }
}

/// [`new_dispatcher`] with the emitter a test holds on to.
pub fn new_dispatcher_with_emitter(
    hd: Option<Arc<dyn HookDispatcher>>,
    resume: Arc<ResumeChannel>,
    em: Arc<dyn Emitter>,
) -> Dispatcher {
    Dispatcher {
        emitter: em,
        ..new_dispatcher(hd, resume)
    }
}

/// Go `lastApproval`.
pub fn last_approval(hd: &StubHookDispatcher) -> ApprovalRecord {
    let approvals = hd.approvals();
    assert!(!approvals.is_empty(), "expected an approval decision");
    approvals.last().unwrap().clone()
}

/// Go `requireDenied`: no prompt, one error response carrying every
/// fragment, and the audit decision is a deny from `source`.
pub fn require_denied(
    em: &CaptureEmitter,
    hd: &StubHookDispatcher,
    source: &str,
    fragments: &[&str],
) {
    assert!(
        em.confirmations().is_empty(),
        "denied calls must not prompt"
    );
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    for f in fragments {
        assert!(
            responses[0].output.contains(f),
            "{} not in {:?}",
            f,
            responses[0].output
        );
    }
    assert_eq!(
        last_approval(hd),
        ApprovalRecord {
            decision: "deny".into(),
            source: source.into(),
        }
    );
}

// --- sessions -------------------------------------------------------------

pub fn session_with(policy: SafetyPolicy) -> SharedSession {
    Session::new().with_safety_policy(policy).shared()
}

/// Go `sess.Permissions = &session.PermissionsConfig{...}`.
pub fn set_session_permissions(sess: &SharedSession, allow: &[&str], ask: &[&str], deny: &[&str]) {
    let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect();
    sess.write().unwrap().permissions = Some(PermissionsConfig {
        allow: v(allow),
        ask: v(ask),
        deny: v(deny),
    });
}

/// A `Dispatcher::process` over a background context.
pub async fn process(
    d: &Dispatcher,
    sess: &SharedSession,
    calls: &[ToolCall],
    tools: &[Tool],
) -> (bool, String) {
    d.process(&Context::background(), sess, calls, tools).await
}

/// Go `t.Context()`: fails instead of hanging when the dispatcher blocks
/// forever (a prompt the test did not expect).
pub async fn finish<F: Future>(f: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(5), f)
        .await
        .expect("timed out: the dispatcher never finished")
}

/// Go `ctx, cancel := context.WithCancel(...)` + `go func() { <-em.confirmed;
/// cancel() }()`: the context is cancelled as soon as `em` sees its first
/// confirmation, so a prompt the test expects unblocks the batch. Fails
/// instead of hanging when no confirmation ever lands.
pub async fn process_cancelled_on_confirmation(
    d: &Dispatcher,
    sess: &SharedSession,
    calls: &[ToolCall],
    tools: &[Tool],
    em: &Arc<CaptureEmitter>,
) -> (bool, String) {
    let mut confirmed = em.arm_confirmed();
    let ctx = Context::background();
    let c2 = ctx.clone();
    let watcher = tokio::spawn(async move {
        if confirmed.wait_for(|v| *v).await.is_ok() {
            c2.cancel.cancel();
        }
    });
    let out =
        tokio::time::timeout(Duration::from_secs(5), d.process(&ctx, sess, calls, tools)).await;
    watcher.abort();
    out.expect("timed out: the dispatcher never asked for confirmation")
}

/// A named handler returning a fixed success result.
pub fn success_handler(out: &'static str) -> Arc<FnHandler> {
    FnHandler::new(move |_| Ok(ToolCallResult::success(out)))
}

// --- out-of-band actions (confirm_test.go) --------------------------------

/// Go `echoCommand`: the action every gate test asks approval for — a shell
/// command, the shape the skills toolset uses for the commands a skill body
/// embeds.
pub fn echo_command() -> ConfirmedRun {
    ConfirmedRun {
        tool_name: safety::SHELL_TOOL_NAME.into(),
        args: HashMap::from([("cmd".to_string(), json!("rm -rf build"))]),
        metadata: HashMap::from([("skill".to_string(), "builder".to_string())]),
    }
}

/// Go `execDone`: stands in for the action itself.
pub fn exec_done() -> ConfirmedExec {
    Box::new(|_: Context, _: ConfirmedRun| Box::pin(async { Ok("done".to_string()) }))
}

// --- blocking hooks (tool_cancel_test.go) -----------------------------------

/// Go `bWait`: blocks until its context dies, then reports the context
/// error — what the executor's fail-closed path produces.
pub const B_WAIT: &str = "wait";

/// Go `newWaitHooks`: an executor whose `wait` builtin blocks. The
/// returned receiver resolves once the first hook is running so a test can
/// cancel mid-dispatch.
pub fn new_wait_hooks(
    cfg: &ruagent_hooks::Config,
) -> (Arc<ExecHookDispatcher>, tokio::sync::watch::Receiver<bool>) {
    let (started, started_rx) = tokio::sync::watch::channel(false);
    let reg = Registry::new();
    reg.register_builtin(
        B_WAIT,
        builtin_fn(move |ctx: Context, _input, _args| {
            let started = started.clone();
            async move {
                let _ = started.send(true);
                ctx.cancel.cancelled().await;
                Err(anyhow::anyhow!("context canceled"))
            }
        }),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let exec = Executor::with_registry(
        Some(cfg),
        dir.path().to_str().unwrap(),
        None,
        Some(Arc::new(reg)),
    );
    (
        Arc::new(ExecHookDispatcher {
            stub: StubHookDispatcher::default(),
            exec,
            dir,
        }),
        started_rx,
    )
}

/// Go `cancelWhenStarted`: a context cancelled as soon as the blocking
/// hook is running. The spawned watcher is aborted when the guard drops,
/// standing in for `t.Cleanup(cancel)`.
pub fn cancel_when_started(
    mut started: tokio::sync::watch::Receiver<bool>,
) -> (Context, tokio::task::JoinHandle<()>) {
    let ctx = Context::background();
    let c2 = ctx.clone();
    let watcher = tokio::spawn(async move {
        if started.wait_for(|v| *v).await.is_ok() {
            c2.cancel.cancel();
        }
    });
    (ctx, watcher)
}

/// Go `requireCanceled`.
pub fn require_canceled(em: &CaptureEmitter, hd: &StubHookDispatcher) {
    assert!(em.confirmations().is_empty());
    assert!(
        em.hook_blocks().is_empty(),
        "a cancellation is not a hook denial"
    );
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    assert!(
        responses[0].output.contains("canceled by the user"),
        "{}",
        responses[0].output
    );
    assert_eq!(
        last_approval(hd),
        ApprovalRecord {
            decision: "canceled".into(),
            source: APPROVAL_SOURCE_CONTEXT_CANCELED.into()
        }
    );
}

/// A zero `hooks.Result` for the stub's canned verdicts.
pub fn empty_result() -> hooks::HookResult {
    hooks::HookResult {
        allowed: false,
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

/// Go `approvedTool` / `deployCall`.
pub fn approved_tool() -> Tool {
    Tool {
        name: "deploy".into(),
        handler: Some(FnHandler::new(|_| Ok(ToolCallResult::success("deployed")))),
        ..Default::default()
    }
}

pub fn deploy_call() -> Vec<ToolCall> {
    vec![ToolCall::function("d1", "deploy", "{}")]
}
