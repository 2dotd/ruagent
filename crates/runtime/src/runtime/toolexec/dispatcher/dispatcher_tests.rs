//! Port of docker-agent `pkg/runtime/toolexec/dispatcher_test.go` (the
//! cases beyond the core ones in `tests.rs`).
//!
//! N/A: `TestDispatcher_APIToolSafety` (the API toolset is not ported; only
//! its config type exists) and `TestDispatcher_ThinkAppender` (the
//! `AppendThought` runtime capability is deferred: there is no scratchpad
//! store behind the dispatcher, so no handler can observe the appender).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::chat::{Document, MessagePartType};
use ruagent_core::tools::{
    DocumentContent, Tool, ToolAnnotations, ToolCall, ToolCallResult, ToolHandler, ToolRuntime,
};
use ruagent_core::{Context, Error, Result};
use ruagent_support::safety;
use tokio::sync::mpsc;

use crate::session::Session;
use crate::testutil::FnHandler;

use super::harness::*;
use super::*;

fn meta_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn approved_session() -> SharedSession {
    Session::new().with_tools_approved(true).shared()
}

fn reject_resume() -> Arc<ResumeChannel> {
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::reject("")));
    resume
}

/// Go `slow`: signals its start, then blocks until released.
struct BlockingHandler {
    running: Arc<AtomicI32>,
    max_running: Arc<AtomicI32>,
    started: tokio::sync::mpsc::Sender<String>,
    release: tokio::sync::watch::Receiver<bool>,
}

#[async_trait]
impl ToolHandler for BlockingHandler {
    async fn call(
        &self,
        ctx: &Context,
        tc: &ToolCall,
        _: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        let current = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_running.fetch_max(current, Ordering::SeqCst);
        let _ = self.started.send(tc.id.clone()).await;
        let mut release = self.release.clone();
        tokio::select! {
            _ = release.wait_for(|v| *v) => Ok(ToolCallResult::success(format!("done {}", tc.id))),
            _ = ctx.cancel.cancelled() => Err(Error::Cancelled),
        }
    }
}

/// Go `streamer`: emits output from the handler context.
struct Streamer;

#[async_trait]
impl ToolHandler for Streamer {
    async fn call(
        &self,
        ctx: &Context,
        _: &ToolCall,
        rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        rt.emit_output(ctx, "first\n").await;
        rt.emit_output(ctx, "second\n").await;
        Ok(ToolCallResult::success("done"))
    }
}

/// A runtime handler that counts its calls and answers `out`.
struct CountingRuntimeHandler {
    calls: StdMutex<usize>,
    out: &'static str,
}

#[async_trait]
impl RuntimeToolHandler for CountingRuntimeHandler {
    async fn call(
        &self,
        _: &Context,
        _: &SharedSession,
        _: &ToolCall,
        _: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        *self.calls.lock().unwrap() += 1;
        Ok(ToolCallResult::success(self.out))
    }
}

/// Go `rt.ConfirmAndRun(ctx, echoCommand, execDone)` from inside a tool
/// handler: the nested action whose post_tool_use hook stops the parent.
struct SkillRunner {
    out: &'static str,
}

#[async_trait]
impl ToolHandler for SkillRunner {
    async fn call(
        &self,
        ctx: &Context,
        _: &ToolCall,
        rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        rt.confirm_and_run(ctx, echo_command(), exec_done()).await?;
        Ok(ToolCallResult::success(self.out))
    }
}

/// The same nested action behind a declared runtime handler.
struct RuntimeSkillRunner;

#[async_trait]
impl RuntimeToolHandler for RuntimeSkillRunner {
    async fn call(
        &self,
        ctx: &Context,
        _: &SharedSession,
        _: &ToolCall,
        rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        rt.confirm_and_run(ctx, echo_command(), exec_done()).await?;
        Ok(ToolCallResult::success("started"))
    }
}

#[tokio::test]
async fn routes_to_toolset_handler() {
    let sess = approved_session();
    let h = FnHandler::new(|tc: &ToolCall| {
        Ok(ToolCallResult::success(format!(
            "hello {}",
            tc.function.arguments
        )))
    });
    let tool = Tool {
        name: "echo".into(),
        handler: Some(h.clone()),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());

    process(
        &d,
        &sess,
        &[ToolCall::function("call_1", "echo", r#"{"x":1}"#)],
        &[tool],
    )
    .await;

    assert_eq!(h.calls.lock().unwrap().len(), 1);
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].output, r#"hello {"x":1}"#);
    assert!(!responses[0].is_error);
}

#[tokio::test]
async fn runs_tool_handlers_in_parallel() {
    let sess = approved_session();
    let running = Arc::new(AtomicI32::new(0));
    let max_running = Arc::new(AtomicI32::new(0));
    let (started, mut started_rx) = tokio::sync::mpsc::channel::<String>(2);
    let (release, release_rx) = tokio::sync::watch::channel(false);
    let tool = Tool {
        name: "slow".into(),
        handler: Some(Arc::new(BlockingHandler {
            running: running.clone(),
            max_running: max_running.clone(),
            started,
            release: release_rx,
        })),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = Arc::new(new_dispatcher_with_emitter(
        None,
        Arc::new(ResumeChannel::default()),
        em.clone(),
    ));
    let (d2, s2) = (d.clone(), sess.clone());
    let task = tokio::spawn(async move {
        d2.process(
            &Context::background(),
            &s2,
            &[
                ToolCall::function("a", "slow", "{}"),
                ToolCall::function("b", "slow", "{}"),
            ],
            std::slice::from_ref(&tool),
        )
        .await
    });

    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(1), started_rx.recv())
            .await
            .expect("timed out waiting for both tool handlers to start");
    }
    release.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .expect("timed out waiting for Process to finish")
        .unwrap();

    assert!(max_running.load(Ordering::SeqCst) >= 2);
    assert_eq!(em.responses().len(), 2);
}

#[tokio::test]
async fn emits_tool_output_from_handler_context() {
    let sess = approved_session();
    let tool = Tool {
        name: "streamer".into(),
        handler: Some(Arc::new(Streamer)),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());

    process(
        &d,
        &sess,
        &[ToolCall::function("call_stream", "streamer", "{}")],
        &[tool],
    )
    .await;

    assert_eq!(
        em.outputs(),
        vec![
            OutputRecord {
                tool_call_id: "call_stream".into(),
                output: "first\n".into()
            },
            OutputRecord {
                tool_call_id: "call_stream".into(),
                output: "second\n".into()
            },
        ]
    );
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].output, "done");
}

#[tokio::test]
async fn records_document_tool_result() {
    let sess = approved_session();
    let h = FnHandler::new(|_: &ToolCall| {
        Ok(ToolCallResult {
            output: "created report".into(),
            documents: vec![DocumentContent {
                name: "report.pdf".into(),
                uri: "file:///report.pdf".into(),
                mime_type: "application/pdf".into(),
                data: "UERG".into(),
                ..Default::default()
            }],
            ..Default::default()
        })
    });
    let tool = Tool {
        name: "report".into(),
        handler: Some(h),
        ..Default::default()
    };
    let d = new_dispatcher(None, Arc::new(ResumeChannel::default()));

    process(
        &d,
        &sess,
        &[ToolCall::function("call_report", "report", "{}")],
        &[tool],
    )
    .await;

    let messages = sess.read().unwrap().get_all_messages();
    assert_eq!(messages.len(), 1);
    let parts = &messages[0].message.multi_content;
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0].kind, Some(MessagePartType::Text));
    assert_eq!(parts[0].text, "created report");
    let document: &Document = parts[1].document.as_ref().expect("a document part");
    assert_eq!(parts[1].kind, Some(MessagePartType::Document));
    assert_eq!(document.name, "report.pdf");
    assert_eq!(document.mime_type, "application/pdf");
    assert_eq!(document.source.inline_data, b"PDF");
}

#[tokio::test]
async fn routes_to_runtime_handler() {
    let sess = approved_session();
    let runtime = Arc::new(CountingRuntimeHandler {
        calls: StdMutex::new(0),
        out: "transferred",
    });
    let mut d = new_dispatcher(None, Arc::new(ResumeChannel::default()));
    d.handlers.insert("transfer_task".into(), runtime.clone());

    // Toolset handler must NOT be called when the tool declares a
    // RuntimeHandler.
    let tool = Tool {
        name: "transfer_task".into(),
        runtime_handler: "transfer_task".into(),
        handler: Some(FnHandler::new(|_: &ToolCall| {
            panic!("toolset handler must not be called when runtime handler exists")
        })),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    d.emitter = em.clone();

    process(
        &d,
        &sess,
        &[ToolCall::function("call_t", "transfer_task", "{}")],
        &[tool],
    )
    .await;

    assert_eq!(*runtime.calls.lock().unwrap(), 1);
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].output, "transferred");
}

#[tokio::test]
async fn tool_name_does_not_select_runtime_handler() {
    let sess = approved_session();
    let runtime = Arc::new(CountingRuntimeHandler {
        calls: StdMutex::new(0),
        out: "runtime",
    });
    let toolset = FnHandler::new(|_: &ToolCall| Ok(ToolCallResult::success("external")));
    let mut d = new_dispatcher(None, Arc::new(ResumeChannel::default()));
    d.handlers.insert("handoff".into(), runtime.clone());
    let tool = Tool {
        name: "handoff".into(),
        handler: Some(toolset.clone()),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    d.emitter = em.clone();

    process(
        &d,
        &sess,
        &[ToolCall::function("call_external", "handoff", "{}")],
        &[tool],
    )
    .await;

    assert_eq!(*runtime.calls.lock().unwrap(), 0);
    assert_eq!(toolset.calls.lock().unwrap().len(), 1);
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].output, "external");
}

#[tokio::test]
async fn missing_declared_runtime_handler_returns_error() {
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());

    process(
        &d,
        &approved_session(),
        &[ToolCall::function("call_missing", "handoff", "{}")],
        &[Tool {
            name: "handoff".into(),
            runtime_handler: "handoff".into(),
            ..Default::default()
        }],
    )
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    assert!(
        responses[0]
            .output
            .contains("Runtime handler \"handoff\" is unavailable"),
        "{}",
        responses[0].output
    );
}

#[tokio::test]
async fn unmarked_tool_without_handler_returns_error() {
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());

    process(
        &d,
        &approved_session(),
        &[ToolCall::function("call_unmarked", "handoff", "{}")],
        &[Tool {
            name: "handoff".into(),
            ..Default::default()
        }],
    )
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    assert!(
        responses[0]
            .output
            .contains("Tool \"handoff\" has no handler"),
        "{}",
        responses[0].output
    );
}

#[tokio::test]
async fn runtime_handler_propagates_nested_stop() {
    let hd = StubHookDispatcher::on(
        hooks::EVENT_POST_TOOL_USE,
        hooks::HookResult {
            allowed: false,
            message: "stop requested".into(),
            ..empty_result()
        },
    );
    let runtime = Arc::new(RuntimeSkillRunner);
    let mut d = new_dispatcher(Some(hd), Arc::new(ResumeChannel::default()));
    d.handlers.insert("run_skill".into(), runtime);
    let em = CaptureEmitter::new();
    d.emitter = em.clone();

    let (stop, message) = process(
        &d,
        &session_with(SafetyPolicy::Autonomous),
        &[ToolCall::function("call_skill", "run_skill", "{}")],
        &[Tool {
            name: "run_skill".into(),
            runtime_handler: "run_skill".into(),
            ..Default::default()
        }],
    )
    .await;

    assert!(stop);
    assert_eq!(message, "stop requested");
    let responses = em.responses();
    assert_eq!(responses.len(), 2);
    assert!(
        responses[1].output.contains("post_tool_use hook stopped"),
        "{}",
        responses[1].output
    );
}

#[tokio::test]
async fn toolset_handler_propagates_nested_stop() {
    let hd = StubHookDispatcher::on(
        hooks::EVENT_POST_TOOL_USE,
        hooks::HookResult {
            allowed: false,
            message: "stop requested".into(),
            ..empty_result()
        },
    );
    let mut d = new_dispatcher(Some(hd), Arc::new(ResumeChannel::default()));
    let em = CaptureEmitter::new();
    d.emitter = em.clone();
    let tool = Tool {
        name: "read_skill".into(),
        handler: Some(Arc::new(SkillRunner { out: "loaded" })),
        ..Default::default()
    };

    let (stop, message) = process(
        &d,
        &session_with(SafetyPolicy::Autonomous),
        &[ToolCall::function("call_skill", "read_skill", "{}")],
        &[tool],
    )
    .await;

    assert!(stop);
    assert_eq!(message, "stop requested");
    let responses = em.responses();
    assert_eq!(responses.len(), 2);
    assert!(
        responses[1].output.contains("post_tool_use hook stopped"),
        "{}",
        responses[1].output
    );
}

#[tokio::test]
async fn unknown_tool_emits_error_response() {
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());

    process(
        &d,
        &Session::new().shared(),
        &[ToolCall::function("ghost", "non_existent", "{}")],
        &[],
    )
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].tool_call_id, "ghost");
    assert!(responses[0].is_error);
    assert!(
        responses[0].output.contains("not available"),
        "{}",
        responses[0].output
    );
}

#[tokio::test]
async fn user_cancellation_stops_batch_and_errors_all_calls() {
    let em = CaptureEmitter::new();
    let mut confirmed = em.arm_confirmed();
    let d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());

    // Cancel as soon as the dispatcher asks for confirmation on the first
    // call. Every call in the batch must receive an error response so the
    // conversation history stays consistent.
    let ctx = Context::background();
    let c2 = ctx.clone();
    let watcher = tokio::spawn(async move {
        if confirmed.wait_for(|v| *v).await.is_ok() {
            c2.cancel.cancel();
        }
    });

    d.process(
        &ctx,
        &Session::new().shared(),
        &[
            ToolCall::function("a", safety::SHELL_TOOL_NAME, "{}"),
            ToolCall::function("b", safety::SHELL_TOOL_NAME, "{}"),
            ToolCall::function("c", safety::SHELL_TOOL_NAME, "{}"),
        ],
        std::slice::from_ref(&never_run()),
    )
    .await;
    watcher.abort();

    let responses = em.responses();
    assert_eq!(responses.len(), 3, "every call must produce a response");
    for r in &responses {
        assert!(
            r.is_error,
            "every cancelled call must surface as an error response"
        );
        assert!(r.output.contains("canceled"), "{}", r.output);
    }
}

#[tokio::test]
async fn resume_reject_emits_error_response_with_reason() {
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::reject("wrong arguments")));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, resume, em.clone());

    process(
        &d,
        &Session::new().shared(),
        &[ToolCall::function("x", safety::SHELL_TOOL_NAME, "{}")],
        std::slice::from_ref(&never_run()),
    )
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    assert!(
        responses[0].output.contains("user rejected"),
        "{}",
        responses[0].output
    );
    assert!(
        responses[0].output.contains("wrong arguments"),
        "{}",
        responses[0].output
    );
}

#[tokio::test]
async fn resume_approve_balanced_flips_session() {
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::approve_balanced()));
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, resume, em.clone());
    let sess = Session::new().shared();

    process(
        &d,
        &sess,
        &[ToolCall::function("x", safety::SHELL_TOOL_NAME, "{}")],
        std::slice::from_ref(&shell_tool(&got)),
    )
    .await;

    assert_eq!(
        got.lock().unwrap().len(),
        1,
        "approve-balanced must run the pending tool"
    );
    assert_eq!(
        sess.read().unwrap().get_safety_policy(),
        SafetyPolicy::Balanced,
        "approve-balanced must persist balanced on the session"
    );
    assert!(
        !sess.read().unwrap().tools_approved,
        "balanced must not backfill tools_approved"
    );
}

// Legacy resume verbs from older clients keep working via normalization:
// approve-safe → balanced.
#[tokio::test]
async fn legacy_resume_approve_safe_normalizes_to_balanced() {
    let kind = ResumeType::parse("approve-safe").expect("legacy verb accepted");
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest {
        kind,
        reason: String::new(),
        tool_name: String::new()
    }));
    let got = Arc::new(StdMutex::new(Vec::new()));
    let mut d = new_dispatcher(None, resume);
    let sess = Session::new().shared();
    d.emitter = CaptureEmitter::new();

    process(
        &d,
        &sess,
        &[ToolCall::function("x", safety::SHELL_TOOL_NAME, "{}")],
        std::slice::from_ref(&shell_tool(&got)),
    )
    .await;

    assert_eq!(got.lock().unwrap().len(), 1);
    assert_eq!(
        sess.read().unwrap().get_safety_policy(),
        SafetyPolicy::Balanced
    );
}

#[tokio::test]
async fn resume_approve_tool_persists_to_session_permissions() {
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::approve_tool("shell")));
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, resume, em.clone());
    let sess = Session::new().shared();

    process(
        &d,
        &sess,
        &[ToolCall::function("x", safety::SHELL_TOOL_NAME, "{}")],
        std::slice::from_ref(&shell_tool(&got)),
    )
    .await;

    assert_eq!(got.lock().unwrap().len(), 1);
    let perms = sess.read().unwrap().permissions.clone();
    let perms = perms.expect("approve-tool must seed session permissions");
    assert!(perms.allow.contains(&"shell".to_string()));
}

#[tokio::test]
async fn read_only_hint_auto_approves() {
    // ToolsApproved=false; no permissions configured.
    let got = Arc::new(StdMutex::new(Vec::new()));
    let got2 = got.clone();
    let tool = Tool {
        name: "read_file".into(),
        annotations: ToolAnnotations {
            read_only_hint: Some(true),
            ..Default::default()
        },
        handler: Some(FnHandler::new(move |tc: &ToolCall| {
            got2.lock().unwrap().push(tc.id.clone());
            Ok(ToolCallResult::success("contents"))
        })),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());

    process(
        &d,
        &Session::new().shared(),
        &[ToolCall::function("r", "read_file", "{}")],
        &[tool],
    )
    .await;

    assert_eq!(*got.lock().unwrap(), vec!["r"]);
    assert!(
        em.confirmations().is_empty(),
        "read-only tool must not prompt the user"
    );
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(!responses[0].is_error);
}

// Explicit Strict is ask-everything: even read-only tools prompt.
#[tokio::test]
async fn strict_prompts_for_read_only_tools() {
    let tool = Tool {
        name: "read_file".into(),
        annotations: ToolAnnotations {
            read_only_hint: Some(true),
            ..Default::default()
        },
        handler: Some(success_handler("contents")),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, reject_resume(), em.clone());

    process(
        &d,
        &session_with(SafetyPolicy::Strict),
        &[ToolCall::function("r", "read_file", "{}")],
        &[tool],
    )
    .await;

    assert_eq!(
        em.confirmations().len(),
        1,
        "explicit strict must prompt for read-only tools"
    );
}

// Balanced auto-approves shell commands the classifier positively
// recognises as safe, and prompts for the rest.
#[tokio::test]
async fn balanced_classifies_shell_commands_safe_command_auto_approves() {
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());

    process(
        &d,
        &session_with(SafetyPolicy::Balanced),
        &[shell_call("s", "git status")],
        std::slice::from_ref(&shell_tool(&got)),
    )
    .await;

    assert_eq!(
        got.lock().unwrap().len(),
        1,
        "balanced must auto-approve classifier-safe shell commands"
    );
    assert!(em.confirmations().is_empty());
}

#[tokio::test]
async fn balanced_classifies_shell_commands_destructive_command_prompts() {
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, reject_resume(), em.clone());

    process(
        &d,
        &session_with(SafetyPolicy::Balanced),
        &[shell_call("s", "rm -rf /tmp/x")],
        std::slice::from_ref(&never_run()),
    )
    .await;

    assert_eq!(
        em.confirmations().len(),
        1,
        "balanced must prompt for destructive shell commands"
    );
    let meta = em.confirmation_meta();
    assert_eq!(meta.len(), 1);
    assert_eq!(
        meta[0].get(safety::META_SAFETY_LABEL).map(String::as_str),
        Some("destructive")
    );
    assert_eq!(
        meta[0].get("blast_radius").map(String::as_str),
        Some("high")
    );
}

#[tokio::test]
async fn balanced_classifies_shell_commands_safe_command_still_prompts_under_strict() {
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, reject_resume(), em.clone());

    process(
        &d,
        &session_with(SafetyPolicy::Strict),
        &[shell_call("s", "git status")],
        std::slice::from_ref(&never_run()),
    )
    .await;

    assert_eq!(em.confirmations().len(), 1);
    assert_eq!(
        em.confirmation_meta()[0]
            .get(safety::META_SAFETY_LABEL)
            .map(String::as_str),
        Some("safe"),
        "strict prompts even for safe commands, with the label attached"
    );
}

// The command carried by run_background_job is classified exactly like a
// shell command: a destructive command cannot be laundered through the
// background-job tool to lose its badge, and a safe one auto-runs.
#[tokio::test]
async fn balanced_classifies_background_job_commands_safe_command_auto_approves() {
    let got = Arc::new(StdMutex::new(Vec::new()));
    let got2 = got.clone();
    let tool = Tool {
        name: safety::BACKGROUND_JOB_TOOL_NAME.into(),
        handler: Some(FnHandler::new(move |_: &ToolCall| {
            got2.lock().unwrap().push("ran");
            Ok(ToolCallResult::success("ok"))
        })),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());

    process(
        &d,
        &session_with(SafetyPolicy::Balanced),
        &[ToolCall::function(
            "b",
            safety::BACKGROUND_JOB_TOOL_NAME,
            r#"{"cmd":"git log --oneline"}"#,
        )],
        &[tool],
    )
    .await;

    assert_eq!(
        *got.lock().unwrap(),
        vec!["ran"],
        "balanced must auto-approve classifier-safe background commands"
    );
    assert!(em.confirmations().is_empty());
}

#[tokio::test]
async fn balanced_classifies_background_job_commands_destructive_command_prompts_with_label() {
    let tool = Tool {
        name: safety::BACKGROUND_JOB_TOOL_NAME.into(),
        handler: Some(FnHandler::new(|_: &ToolCall| panic!("must not run"))),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, reject_resume(), em.clone());

    process(
        &d,
        &session_with(SafetyPolicy::Balanced),
        &[ToolCall::function(
            "b",
            safety::BACKGROUND_JOB_TOOL_NAME,
            r#"{"cmd":"rm -rf /tmp/x"}"#,
        )],
        &[tool],
    )
    .await;

    assert_eq!(em.confirmations().len(), 1);
    let meta = em.confirmation_meta();
    assert_eq!(meta.len(), 1);
    assert_eq!(
        meta[0].get(safety::META_SAFETY_LABEL).map(String::as_str),
        Some("destructive")
    );
    assert_eq!(
        meta[0].get("blast_radius").map(String::as_str),
        Some("high")
    );
}

// Restricted is the fail-closed profile for unattended runs: safe calls
// auto-run, everything else is rejected outright — no confirmation prompt,
// no tool execution — with the stable mode_restricted audit source on both
// legs.
#[tokio::test]
async fn restricted_fail_closed_safe_command_auto_approves() {
    let hd = StubHookDispatcher::new();
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(
        &d,
        &session_with(SafetyPolicy::Restricted),
        &[shell_call("s", "git status")],
        std::slice::from_ref(&shell_tool(&got)),
    )
    .await;

    assert_eq!(
        got.lock().unwrap().len(),
        1,
        "restricted must auto-approve classifier-safe shell commands"
    );
    assert!(em.confirmations().is_empty());
    assert_eq!(
        hd.approvals(),
        vec![ApprovalRecord {
            decision: "allow".into(),
            source: APPROVAL_SOURCE_MODE_RESTRICTED.into()
        }]
    );
}

async fn restricted_fail_closed_denies(tool_name: &str, args: &str) {
    let hd = StubHookDispatcher::new();
    let sess = session_with(SafetyPolicy::Restricted);
    let tool = Tool {
        name: tool_name.into(),
        handler: Some(FnHandler::new(|_: &ToolCall| {
            panic!("must not run under restricted")
        })),
        ..Default::default()
    };
    // No Resume channel answer: if the dispatcher wrongly asked for
    // confirmation it would block, so cancel on the first confirmation
    // event to fail cleanly instead of hanging.
    let em = CaptureEmitter::new();
    let mut confirmed = em.arm_confirmed();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );
    let ctx = Context::background();
    let c2 = ctx.clone();
    let watcher = tokio::spawn(async move {
        if confirmed.wait_for(|v| *v).await.is_ok() {
            c2.cancel.cancel();
        }
    });

    d.process(
        &ctx,
        &sess,
        &[ToolCall::function("x", tool_name, args)],
        std::slice::from_ref(&tool),
    )
    .await;
    watcher.abort();

    assert!(
        em.confirmations().is_empty(),
        "restricted must deny without asking for confirmation"
    );
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    assert!(
        responses[0].output.contains("restricted safety mode"),
        "{}",
        responses[0].output
    );
    assert!(
        responses[0]
            .output
            .contains("the mode's fallback denies instead of asking"),
        "deny message must blame the mode fallback, not the whole session: {}",
        responses[0].output
    );
    assert_eq!(
        hd.approvals(),
        vec![ApprovalRecord {
            decision: "deny".into(),
            source: APPROVAL_SOURCE_MODE_RESTRICTED.into()
        }]
    );
}

#[tokio::test]
async fn restricted_fail_closed_destructive_command_is_denied_without_prompting() {
    restricted_fail_closed_denies(safety::SHELL_TOOL_NAME, r#"{"cmd":"rm -rf /tmp/x"}"#).await;
}

#[tokio::test]
async fn restricted_fail_closed_unknown_tool_is_denied_without_prompting() {
    restricted_fail_closed_denies("custom_tool", "{}").await;
}

// A custom deny rule blocks a call even under Autonomous.
#[tokio::test]
async fn deny_rule_blocks_under_autonomous() {
    let mut d = new_dispatcher(None, Arc::new(ResumeChannel::default()));
    d.permissions = team_rules(&[], &["shell:cmd=sudo *"]);
    let em = CaptureEmitter::new();
    d.emitter = em.clone();

    process(
        &d,
        &session_with(SafetyPolicy::Autonomous),
        &[shell_call("s", "sudo rm -rf /")],
        std::slice::from_ref(&never_run()),
    )
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    assert!(
        responses[0].output.contains("denied"),
        "{}",
        responses[0].output
    );
}

// -- rules, hints, confirmation metadata --------------------------------------

// Go TestDispatcher_CommandRulesSeeTheExecutedCommand: a rule on "cmd" sees
// the command whatever key the call spelled it under.
async fn command_alias_cannot_dodge_deny_rule(tool_name: &str) {
    let mut d = new_dispatcher(None, Arc::new(ResumeChannel::default()));
    d.permissions = team_checkers(&[], &[], &[&format!("{tool_name}:cmd=sudo *")]);
    let em = CaptureEmitter::new();
    d.emitter = em.clone();
    let tool = Tool {
        name: tool_name.into(),
        handler: Some(FnHandler::new(|_: &ToolCall| panic!("must not run"))),
        ..Default::default()
    };

    process(
        &d,
        &session_with(SafetyPolicy::Autonomous),
        &[ToolCall::function(
            "s",
            tool_name,
            r#"{"command":"sudo rm -rf /"}"#,
        )],
        std::slice::from_ref(&tool),
    )
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    assert!(
        responses[0].output.contains("denied"),
        "{}",
        responses[0].output
    );
}

async fn always_allow_grant_covers_alias_calls(tool_name: &str) {
    let sess = Session::new()
        .with_safety_policy(SafetyPolicy::Strict)
        .shared();
    set_session_permissions(&sess, &[&format!("{tool_name}:cmd=git*")], &[], &[]);

    let got = Arc::new(StdMutex::new(Vec::new()));
    let g = got.clone();
    let tool = Tool {
        name: tool_name.into(),
        handler: Some(FnHandler::new(move |tc: &ToolCall| {
            g.lock().unwrap().push(tc.function.arguments.clone());
            Ok(ToolCallResult::success("ok"))
        })),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());

    finish(process(
        &d,
        &sess,
        &[ToolCall::function(
            "s",
            tool_name,
            r#"{"command":"git fetch"}"#,
        )],
        std::slice::from_ref(&tool),
    ))
    .await;

    assert_eq!(
        got.lock().unwrap().len(),
        1,
        "the grant was built from the executed command and must match it again"
    );
    assert!(em.confirmations().is_empty());
}

#[tokio::test]
async fn command_rules_see_the_executed_command_shell_alias_cannot_dodge_a_deny_rule() {
    command_alias_cannot_dodge_deny_rule(safety::SHELL_TOOL_NAME).await;
}

#[tokio::test]
async fn command_rules_see_the_executed_command_background_job_alias_cannot_dodge_a_deny_rule() {
    command_alias_cannot_dodge_deny_rule(safety::BACKGROUND_JOB_TOOL_NAME).await;
}

#[tokio::test]
async fn command_rules_see_the_executed_command_shell_always_allow_grant_covers_alias_calls() {
    always_allow_grant_covers_alias_calls(safety::SHELL_TOOL_NAME).await;
}

#[tokio::test]
async fn command_rules_see_the_executed_command_background_job_always_allow_grant_covers_alias_calls()
 {
    always_allow_grant_covers_alias_calls(safety::BACKGROUND_JOB_TOOL_NAME).await;
}

// DestructiveHint on a non-approved tool must surface as blast_radius=high
// in the confirmation event metadata so the UI can render a warning tier
// without duplicating the classification logic.
#[tokio::test]
async fn destructive_hint_emits_high_blast_radius_metadata() {
    let tool = Tool {
        name: "delete_task".into(),
        annotations: ToolAnnotations {
            destructive_hint: Some(true),
            ..Default::default()
        },
        handler: Some(success_handler("ok")),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, reject_resume(), em.clone());

    finish(process(
        &d,
        &Session::new().shared(),
        &[ToolCall::function("x", "delete_task", "{}")],
        std::slice::from_ref(&tool),
    ))
    .await;

    assert_eq!(em.confirmations().len(), 1);
    let meta = em.confirmation_meta();
    assert_eq!(meta.len(), 1);
    assert_eq!(
        meta[0].get("blast_radius").map(String::as_str),
        Some("high")
    );
}

// A tool without ReadOnlyHint / DestructiveHint must not leak a
// blast_radius verdict into the confirmation event.
#[tokio::test]
async fn unannotated_tool_emits_no_blast_radius() {
    let tool = Tool {
        name: "custom_tool".into(),
        handler: Some(success_handler("ok")),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, reject_resume(), em.clone());

    finish(process(
        &d,
        &Session::new().shared(),
        &[ToolCall::function("x", "custom_tool", "{}")],
        std::slice::from_ref(&tool),
    ))
    .await;

    assert_eq!(em.confirmations().len(), 1);
    if let Some(meta) = em.confirmation_meta().first() {
        assert!(
            !meta.contains_key("blast_radius"),
            "unannotated tools must not emit blast_radius"
        );
    }
}

// Under Balanced, a read-only tool auto-approves via the mode table —
// but a SESSION-tier ask rule still wins: it is direct user intent and
// beats every mode.
#[tokio::test]
async fn session_ask_rule_prompts_even_under_balanced() {
    let sess = session_with(SafetyPolicy::Balanced);
    set_session_permissions(&sess, &[], &["*"], &[]);
    let tool = Tool {
        name: "read_file".into(),
        annotations: ToolAnnotations {
            read_only_hint: Some(true),
            ..Default::default()
        },
        handler: Some(success_handler("contents")),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, reject_resume(), em.clone());

    finish(process(
        &d,
        &sess,
        &[ToolCall::function("r", "read_file", "{}")],
        std::slice::from_ref(&tool),
    ))
    .await;

    assert_eq!(
        em.confirmations().len(),
        1,
        "session ask rule must prompt even under balanced"
    );
}

// A TEAM-tier ask rule is agent-author advisory and yields to the
// user-chosen Balanced mode for safe calls.
#[tokio::test]
async fn team_ask_rule_yields_to_balanced_for_read_only_tools() {
    let mut d = new_dispatcher(None, Arc::new(ResumeChannel::default()));
    d.permissions = team_checkers(&[], &["*"], &[]);
    let em = CaptureEmitter::new();
    d.emitter = em.clone();
    let tool = Tool {
        name: "read_file".into(),
        annotations: ToolAnnotations {
            read_only_hint: Some(true),
            ..Default::default()
        },
        handler: Some(success_handler("contents")),
        ..Default::default()
    };

    finish(process(
        &d,
        &session_with(SafetyPolicy::Balanced),
        &[ToolCall::function("r", "read_file", "{}")],
        std::slice::from_ref(&tool),
    ))
    .await;

    assert_eq!(
        em.calls().len(),
        1,
        "balanced + ReadOnlyHint must auto-approve past a team ask rule"
    );
    assert!(em.confirmations().is_empty());
}

// Balanced asks about tools the classifier has no positive knowledge
// of (no annotations, unknown label).
#[tokio::test]
async fn balanced_prompts_for_unknown_tools() {
    let tool = Tool {
        name: "custom_tool".into(),
        handler: Some(success_handler("ok")),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, reject_resume(), em.clone());

    finish(process(
        &d,
        &session_with(SafetyPolicy::Balanced),
        &[ToolCall::function("x", "custom_tool", "{}")],
        std::slice::from_ref(&tool),
    ))
    .await;

    assert_eq!(
        em.confirmations().len(),
        1,
        "balanced must ask for unknown tools"
    );
}

#[tokio::test]
async fn balanced_prompts_for_destructive_hint_tools() {
    let tool = Tool {
        name: "delete_task".into(),
        annotations: ToolAnnotations {
            destructive_hint: Some(true),
            ..Default::default()
        },
        handler: Some(success_handler("ok")),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, reject_resume(), em.clone());

    finish(process(
        &d,
        &session_with(SafetyPolicy::Balanced),
        &[ToolCall::function("x", "delete_task", "{}")],
        std::slice::from_ref(&tool),
    ))
    .await;

    assert_eq!(em.confirmations().len(), 1);
}

#[tokio::test]
async fn resume_approve_autonomous_flips_session() {
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::approve_autonomous()));
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, resume, em.clone());
    let sess = Session::new().shared();

    process(
        &d,
        &sess,
        &[ToolCall::function("x", safety::SHELL_TOOL_NAME, "{}")],
        std::slice::from_ref(&shell_tool(&got)),
    )
    .await;

    assert_eq!(got.lock().unwrap().len(), 1);
    assert_eq!(
        sess.read().unwrap().get_safety_policy(),
        SafetyPolicy::Autonomous
    );
    assert!(
        sess.read().unwrap().tools_approved,
        "autonomous must backfill the legacy flag"
    );
}

#[tokio::test]
async fn deny_by_permissions_emits_error_response() {
    let mut d = new_dispatcher(None, Arc::new(ResumeChannel::default()));
    d.permissions = vec![new_deny_checker(safety::SHELL_TOOL_NAME)];
    let em = CaptureEmitter::new();
    d.emitter = em.clone();

    process(
        &d,
        &Session::new().shared(),
        &[ToolCall::function("x", safety::SHELL_TOOL_NAME, "{}")],
        std::slice::from_ref(&never_run()),
    )
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    assert!(
        responses[0].output.contains("denied by test policy"),
        "{}",
        responses[0].output
    );
}

// -- tool_response_transform ---------------------------------------------------

// When a configured hook returns UpdatedToolResponse, the dispatcher
// applies it BEFORE event emission, the recorded chat message, and the
// post_tool_use hook input.
#[tokio::test]
async fn tool_response_transform_rewrites_output() {
    let original = "raw output with a secret";
    let rewritten = "output with [REDACTED]";
    let tool = Tool {
        name: "leaky".into(),
        category: "filesystem".into(),
        handler: Some(success_handler(original)),
        ..Default::default()
    };
    let hd = StubHookDispatcher::on(
        hooks::EVENT_TOOL_RESPONSE_TRANSFORM,
        hooks::HookResult {
            allowed: true,
            updated_tool_response: Some(rewritten.into()),
            ..empty_result()
        },
    );
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(
        &d,
        &approved_session(),
        &[ToolCall::function("r", "leaky", "{}")],
        std::slice::from_ref(&tool),
    )
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert_eq!(
        responses[0].output, rewritten,
        "emitted response must carry the rewritten payload"
    );
    let messages = em.messages();
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].message.content, rewritten,
        "recorded chat message must carry the rewritten payload"
    );

    // post_tool_use must see the rewritten payload in its input —
    // proves the rewrite happens before the post-hook fires.
    let post = hd
        .last_post_tool_input()
        .expect("post_tool_use must have been dispatched");
    assert_eq!(
        post.tool_response, rewritten,
        "post_tool_use input must reflect the rewrite"
    );
}

// With no Hooks dispatcher the original output flows through untouched.
#[tokio::test]
async fn tool_response_transform_is_no_op_without_hooks() {
    let original = "untouched output";
    let tool = Tool {
        name: "leaky".into(),
        category: "filesystem".into(),
        handler: Some(success_handler(original)),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());

    process(
        &d,
        &approved_session(),
        &[ToolCall::function("r", "leaky", "{}")],
        std::slice::from_ref(&tool),
    )
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].output, original);
    let messages = em.messages();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].message.content, original);
}

// The synthesised-error path: rejection / hook-block / cancellation
// messages also flow through tool_response_transform, so a configured
// scrubber sees the same payload the runtime would otherwise emit.
#[tokio::test]
async fn tool_response_transform_applies_to_error_response() {
    let rewritten = "rejected with [REDACTED] secret";
    let hd = StubHookDispatcher::on(
        hooks::EVENT_TOOL_RESPONSE_TRANSFORM,
        hooks::HookResult {
            allowed: true,
            updated_tool_response: Some(rewritten.into()),
            ..empty_result()
        },
    );
    let mut d = new_dispatcher(Some(hd), Arc::new(ResumeChannel::default()));
    d.permissions = vec![new_deny_checker(safety::SHELL_TOOL_NAME)];
    let em = CaptureEmitter::new();
    d.emitter = em.clone();

    process(
        &d,
        &Session::new().shared(),
        &[ToolCall::function("x", safety::SHELL_TOOL_NAME, "{}")],
        std::slice::from_ref(&never_run()),
    )
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    assert_eq!(
        responses[0].output, rewritten,
        "synthesised error response must also flow through the transform"
    );
}

// -- confirmation metadata ------------------------------------------------------

// A toolset's static [Tool.metadata] reaches the tool-call confirmation
// event when the user is prompted.
#[tokio::test]
async fn confirmation_carries_tool_metadata() {
    let tool = Tool {
        name: safety::SHELL_TOOL_NAME.into(),
        metadata: meta_map(&[("danger", "high"), ("category", "exec")]),
        handler: Some(FnHandler::new(|_: &ToolCall| panic!("must not run"))),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, reject_resume(), em.clone());

    finish(process(
        &d,
        &Session::new().shared(),
        &[ToolCall::function("x", safety::SHELL_TOOL_NAME, "{}")],
        std::slice::from_ref(&tool),
    ))
    .await;

    assert_eq!(em.confirmations().len(), 1);
    let meta = em.confirmation_meta();
    assert_eq!(meta.len(), 1);
    assert_eq!(
        meta[0],
        meta_map(&[
            ("danger", "high"),
            ("category", "exec"),
            ("safety_label", "unknown"),
            ("blast_radius", "unknown"),
        ])
    );
}

// A permission_request hook can enrich the confirmation metadata, and
// hook keys win over the toolset's own keys on a clash.
#[tokio::test]
async fn confirmation_merges_hook_metadata() {
    let tool = Tool {
        name: safety::SHELL_TOOL_NAME.into(),
        metadata: meta_map(&[("danger", "high"), ("source", "toolset")]),
        handler: Some(FnHandler::new(|_: &ToolCall| panic!("must not run"))),
        ..Default::default()
    };
    // Hook allows the prompt to proceed (no short-circuit) but contributes
    // metadata, overriding the toolset's "source" key.
    let hd = StubHookDispatcher::on(
        hooks::EVENT_PERMISSION_REQUEST,
        hooks::HookResult {
            allowed: true,
            metadata: Some(meta_map(&[("source", "hook"), ("reason", "policy-x")])),
            ..empty_result()
        },
    );
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(Some(hd), reject_resume(), em.clone());

    finish(process(
        &d,
        &Session::new().shared(),
        &[ToolCall::function("x", safety::SHELL_TOOL_NAME, "{}")],
        std::slice::from_ref(&tool),
    ))
    .await;

    let meta = em.confirmation_meta();
    assert_eq!(meta.len(), 1);
    assert_eq!(
        meta[0],
        meta_map(&[
            ("danger", "high"),
            ("source", "hook"),
            ("reason", "policy-x"),
            ("safety_label", "unknown"),
            ("blast_radius", "unknown"),
        ])
    );
}

// Even when neither the toolset nor a hook contributed metadata, the
// confirmation event still carries the runtime's safety label.
#[tokio::test]
async fn confirmation_metadata_carries_safety_label() {
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, reject_resume(), em.clone());

    finish(process(
        &d,
        &Session::new().shared(),
        &[ToolCall::function("x", safety::SHELL_TOOL_NAME, "{}")],
        std::slice::from_ref(&never_run()),
    ))
    .await;

    let meta = em.confirmation_meta();
    assert_eq!(meta.len(), 1);
    assert_eq!(
        meta[0],
        meta_map(&[("safety_label", "unknown"), ("blast_radius", "unknown")])
    );
}

// -- preempt-yolo lane -------------------------------------------------------------

fn preempt_yolo(
    decision: Decision,
    reason: &str,
    metadata: Option<BTreeMap<String, String>>,
) -> hooks::HookResult {
    hooks::HookResult {
        allowed: true,
        decision,
        decision_reason: reason.into(),
        metadata,
        ..empty_result()
    }
}

// An Ask verdict must route to user confirmation even when ToolsApproved
// (--yolo / Allow All) would otherwise auto-run the call. The hook's
// metadata reaches the confirmation event.
#[tokio::test]
async fn pre_tool_use_pre_yolo_ask_preempts_yolo() {
    let hd = StubHookDispatcher::on(
        hooks::EVENT_PRE_TOOL_USE_PRE_YOLO,
        preempt_yolo(
            Decision::Ask,
            "rm -rf <path>: irreversible",
            Some(meta_map(&[
                ("blast_radius", "high"),
                ("category", "fs-delete"),
            ])),
        ),
    );
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(Some(hd), Arc::new(ResumeChannel::default()), em.clone());

    process_cancelled_on_confirmation(
        &d,
        &approved_session(),
        &[shell_call("danger", "rm -rf /tmp/x")],
        std::slice::from_ref(&never_run()),
        &em,
    )
    .await;

    assert_eq!(
        em.confirmations().len(),
        1,
        "Ask must route to user confirmation despite --yolo"
    );
    let meta = em.confirmation_meta();
    assert_eq!(meta.len(), 1);
    assert_eq!(
        meta[0].get("blast_radius").map(String::as_str),
        Some("high"),
        "preempt-yolo hook Metadata must reach the confirmation event"
    );
    assert_eq!(
        meta[0].get("category").map(String::as_str),
        Some("fs-delete")
    );
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    assert!(
        responses[0].output.contains("canceled by the user"),
        "{}",
        responses[0].output
    );
}

// A session-scoped allow pattern (the interactive "T" decision, stored
// in the session permissions) auto-runs a matching call even when the
// preempt-yolo lane returns Ask.
#[tokio::test]
async fn pre_tool_use_pre_yolo_ask_honors_session_allow() {
    let sess = Session::new().shared();
    // The exact pattern BuildPermissionPattern produces for a "T" grant
    // on `mkdir foo`.
    set_session_permissions(&sess, &["shell:cmd=mkdir*"], &[], &[]);
    let got = Arc::new(StdMutex::new(Vec::new()));
    let hd = StubHookDispatcher::on(
        hooks::EVENT_PRE_TOOL_USE_PRE_YOLO,
        preempt_yolo(Decision::Ask, "unknown command", None),
    );
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(Some(hd), Arc::new(ResumeChannel::default()), em.clone());

    finish(process(
        &d,
        &sess,
        &[shell_call("x", "mkdir bar")],
        std::slice::from_ref(&shell_tool(&got)),
    ))
    .await;

    assert_eq!(
        got.lock().unwrap().len(),
        1,
        "session allow grant must auto-run despite preempt-yolo Ask"
    );
    assert!(
        em.confirmations().is_empty(),
        "an informed 'always allow' grant must not re-prompt"
    );
}

// A "T = always allow mkdir*" grant is a plain prefix pattern in the
// generic matcher and would also cover "mkdir x && rm -rf ~". Overriding
// a preempt-yolo Ask requires the word-boundary, no-metacharacter
// reading: the compound call must still prompt.
#[tokio::test]
async fn pre_tool_use_pre_yolo_ask_session_allow_refuses_compound() {
    let sess = Session::new().shared();
    set_session_permissions(&sess, &["shell:cmd=mkdir*"], &[], &[]);
    let hd = StubHookDispatcher::on(
        hooks::EVENT_PRE_TOOL_USE_PRE_YOLO,
        preempt_yolo(
            Decision::Ask,
            "rm -rf <path>: irreversible",
            Some(meta_map(&[("blast_radius", "high")])),
        ),
    );
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(Some(hd), Arc::new(ResumeChannel::default()), em.clone());

    process_cancelled_on_confirmation(
        &d,
        &sess,
        &[shell_call("x", "mkdir x && rm -rf ~")],
        std::slice::from_ref(&never_run()),
        &em,
    )
    .await;

    assert_eq!(
        em.confirmations().len(),
        1,
        "a prefix grant must not silence the safety Ask for a compound command"
    );
}

// A matching allow pattern in the TEAM/config layer must NOT override a
// preempt-yolo Ask; only the session-scoped layer overrides.
#[tokio::test]
async fn pre_tool_use_pre_yolo_ask_guards_team_allow() {
    let mut d = new_dispatcher(None, Arc::new(ResumeChannel::default()));
    d.permissions = team_rules(&["shell:cmd=mkdir*"], &[]);
    let hd = StubHookDispatcher::on(
        hooks::EVENT_PRE_TOOL_USE_PRE_YOLO,
        preempt_yolo(Decision::Ask, "unknown command", None),
    );
    d.hooks = Some(hd);
    let em = CaptureEmitter::new();
    d.emitter = em.clone();

    process_cancelled_on_confirmation(
        &d,
        &Session::new().shared(),
        &[shell_call("x", "mkdir bar")],
        std::slice::from_ref(&never_run()),
        &em,
    )
    .await;

    assert_eq!(
        em.confirmations().len(),
        1,
        "team/config allow must not override preempt-yolo Ask"
    );
}

// A preempt-yolo Deny verdict goes straight to an error response without
// emitting a confirmation event or consulting permission_request.
#[tokio::test]
async fn pre_tool_use_pre_yolo_deny_short_circuits() {
    let hd = StubHookDispatcher::on(
        hooks::EVENT_PRE_TOOL_USE_PRE_YOLO,
        hooks::HookResult {
            allowed: false,
            decision: Decision::Deny,
            decision_reason: "blocked by policy".into(),
            ..empty_result()
        },
    );
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(
        &d,
        &approved_session(),
        &[shell_call("x", "rm -rf /tmp/x")],
        std::slice::from_ref(&never_run()),
    )
    .await;

    assert!(
        em.confirmations().is_empty(),
        "Deny must not emit a confirmation event"
    );
    assert_eq!(
        hd.count(hooks::EVENT_PERMISSION_REQUEST),
        0,
        "Deny must not consult permission_request"
    );
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    assert!(
        responses[0].output.contains("pre_tool_use hook"),
        "{}",
        responses[0].output
    );
    assert!(
        responses[0].output.contains("blocked by policy"),
        "{}",
        responses[0].output
    );

    // The hook-blocked event carries the call and the same message.
    let blocks = em.hook_blocks();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].tool_call.id, "x");
    assert_eq!(blocks[0].message, responses[0].output);
}

// An Allow verdict from the preempt-yolo lane is informational; the
// pipeline still proceeds. With ToolsApproved=true the call auto-runs.
#[tokio::test]
async fn pre_tool_use_pre_yolo_allow_is_advisory() {
    let got = Arc::new(StdMutex::new(Vec::new()));
    let hd = StubHookDispatcher::on(
        hooks::EVENT_PRE_TOOL_USE_PRE_YOLO,
        preempt_yolo(Decision::Allow, "", None),
    );
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(Some(hd), Arc::new(ResumeChannel::default()), em.clone());

    process(
        &d,
        &approved_session(),
        &[shell_call("x", "ls /tmp")],
        std::slice::from_ref(&shell_tool(&got)),
    )
    .await;

    assert_eq!(
        got.lock().unwrap().len(),
        1,
        "Allow from preempt-yolo lane is advisory; --yolo must still allow the call"
    );
    assert!(em.confirmations().is_empty());
}

// When --yolo (ToolsApproved) auto-approves the call, the default
// pre_tool_use lane is NOT consulted: only entries that explicitly opt
// into preempt_yolo:true run before the decision.
#[tokio::test]
async fn pre_tool_use_default_lane_skipped_under_yolo() {
    let got = Arc::new(StdMutex::new(Vec::new()));
    // A default-lane pre_tool_use hook that WOULD ask the user — but
    // must not be consulted because --yolo auto-approved upstream.
    let hd = StubHookDispatcher::on(
        hooks::EVENT_PRE_TOOL_USE,
        hooks::HookResult {
            allowed: true,
            decision: Decision::Ask,
            decision_reason: "would normally ask".into(),
            ..empty_result()
        },
    );
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(
        &d,
        &approved_session(),
        &[shell_call("x", "ls /tmp")],
        std::slice::from_ref(&shell_tool(&got)),
    )
    .await;

    assert_eq!(
        got.lock().unwrap().len(),
        1,
        "--yolo must auto-run when no preempt-yolo hook is registered"
    );
    assert!(
        !hd.dispatched()
            .iter()
            .any(|e| e == hooks::EVENT_PRE_TOOL_USE),
        "default pre_tool_use lane must not fire under --yolo; only preempt_yolo:true entries do: {:?}",
        hd.dispatched()
    );
    assert!(em.confirmations().is_empty());
}

// -- non-interactive -------------------------------------------------------------

// Any path that would reach askUser in a non-interactive session (eval,
// MCP serve, A2A adapter) must auto-deny rather than block on the
// Resume channel.
#[tokio::test]
async fn non_interactive_ask_auto_denies() {
    let sess = Session::new()
        .with_tools_approved(true)
        .with_non_interactive(true)
        .shared();
    let hd = StubHookDispatcher::on(
        hooks::EVENT_PRE_TOOL_USE_PRE_YOLO,
        preempt_yolo(
            Decision::Ask,
            "rm -rf <path>: irreversible",
            Some(meta_map(&[("blast_radius", "high")])),
        ),
    );
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(Some(hd), Arc::new(ResumeChannel::default()), em.clone());

    finish(process(
        &d,
        &sess,
        &[shell_call("danger", "rm -rf /tmp/x")],
        std::slice::from_ref(&never_run()),
    ))
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(
        responses[0].is_error,
        "non-interactive ask must produce an error tool response"
    );
    assert!(
        responses[0].output.contains("non-interactive"),
        "deny message should name the cause so eval traces are debuggable: {}",
        responses[0].output
    );
    assert!(
        em.confirmations().is_empty(),
        "confirmation event must not be emitted in non-interactive mode — there is no one to confirm"
    );
}

// The no-rule-matched path: a non-interactive session with no
// preempt-yolo hook, no checker rules, no readonly hint, and no --yolo.
#[tokio::test]
async fn non_interactive_default_ask_auto_denies() {
    let sess = Session::new().with_non_interactive(true).shared();
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());

    finish(process(
        &d,
        &sess,
        &[shell_call("x", "docker ps")],
        std::slice::from_ref(&never_run()),
    ))
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    assert!(
        responses[0].output.contains("non-interactive"),
        "{}",
        responses[0].output
    );
}

// -- result bounding, prepare-confirmation -----------------------------------------

async fn bounds_results_after_hooks(category: &str, use_hook: bool) {
    let payload = "x".repeat(100_000);
    let p = payload.clone();
    let tool = Tool {
        name: "output".into(),
        category: category.into(),
        handler: Some(FnHandler::new(move |_: &ToolCall| {
            Ok(ToolCallResult::error(p.clone()))
        })),
        ..Default::default()
    };
    // Go's stub returns only UpdatedToolResponse here (Allowed stays
    // false): a transform is applied whatever its Allowed flag says.
    let hd: Option<Arc<dyn HookDispatcher>> = if use_hook {
        Some(StubHookDispatcher::on(
            hooks::EVENT_TOOL_RESPONSE_TRANSFORM,
            hooks::HookResult {
                updated_tool_response: Some(payload.clone()),
                ..empty_result()
            },
        ))
    } else {
        None
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(hd, Arc::new(ResumeChannel::default()), em.clone());

    process(
        &d,
        &approved_session(),
        &[ToolCall::function("call", "output", "{}")],
        std::slice::from_ref(&tool),
    )
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    let messages = em.messages();
    assert_eq!(messages.len(), 1);
    assert!(responses[0].is_error);
    assert_eq!(responses[0].output, messages[0].message.content);
    if category == "memory" {
        assert_eq!(responses[0].output, payload);
    } else {
        assert!(
            responses[0].output.len() <= 50 * 1024,
            "{}: {} bytes",
            category,
            responses[0].output.len()
        );
    }
}

#[tokio::test]
async fn bounds_results_after_hooks_shell() {
    bounds_results_after_hooks("shell", false).await;
}

#[tokio::test]
async fn bounds_results_after_hooks_shell_hook() {
    bounds_results_after_hooks("shell", true).await;
}

#[tokio::test]
async fn bounds_results_after_hooks_background_jobs() {
    bounds_results_after_hooks("background_jobs", false).await;
}

#[tokio::test]
async fn bounds_results_after_hooks_background_jobs_hook() {
    bounds_results_after_hooks("background_jobs", true).await;
}

#[tokio::test]
async fn bounds_results_after_hooks_memory() {
    bounds_results_after_hooks("memory", false).await;
}

#[tokio::test]
async fn bounds_results_after_hooks_memory_hook() {
    bounds_results_after_hooks("memory", true).await;
}

async fn prepare_confirmation_per_prompt(approved: bool) {
    let sess = Session::new().with_tools_approved(approved).shared();
    let resume = Arc::new(ResumeChannel::buffered(2));
    for _ in 0..2 {
        assert!(resume.send(ResumeRequest::approve()));
    }
    let prepared = Arc::new(StdMutex::new(0));
    let p = prepared.clone();
    let mut d = new_dispatcher(None, resume);
    d.prepare_confirmation = Some(Arc::new(move |_rx: &mut mpsc::Receiver<ResumeRequest>| {
        *p.lock().unwrap() += 1;
    }));
    let tool = Tool {
        name: safety::SHELL_TOOL_NAME.into(),
        handler: Some(success_handler("done")),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    d.emitter = em.clone();

    finish(process(
        &d,
        &sess,
        &[
            ToolCall::function("first", safety::SHELL_TOOL_NAME, "{}"),
            ToolCall::function("second", safety::SHELL_TOOL_NAME, "{}"),
        ],
        std::slice::from_ref(&tool),
    ))
    .await;

    let want = usize::from(!approved) * 2;
    assert_eq!(*prepared.lock().unwrap(), want);
    assert_eq!(em.confirmations().len(), want);
    let responses = em.responses();
    assert_eq!(responses.len(), 2);
    for r in &responses {
        assert!(!r.is_error);
    }
}

#[tokio::test]
async fn prepare_confirmation_per_prompt_approved_false() {
    prepare_confirmation_per_prompt(false).await;
}

#[tokio::test]
async fn prepare_confirmation_per_prompt_approved_true() {
    prepare_confirmation_per_prompt(true).await;
}
