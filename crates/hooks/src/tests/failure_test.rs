//! Port of `pkg/hooks/failure_test.go`.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_core::context::Context;
use serde_json::{json, Map};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::Interest;
use tracing::{Event, Metadata, Subscriber};

use super::helpers::*;
use crate::config::{event_contract, Hook};
use crate::executor::Executor;
use crate::handler::{Handler, HandlerResult, Registry};
use crate::protocol::{parse_stdout_json, validate_output};
use crate::types::{
    Decision, EventType, HookResult, HookSpecificOutput, Input, Output, DECISION_BLOCK_VALUE,
};

/// Go `pipelineHandlerFunc` returning a fixed outcome.
struct Fixed {
    res: HandlerResult,
    err: Option<String>,
}

#[async_trait]
impl Handler for Fixed {
    async fn run(&self, _: &Context, _: &[u8]) -> anyhow::Result<HandlerResult> {
        match &self.err {
            Some(e) => Err(anyhow::anyhow!("{e}")),
            None => Ok(self.res.clone()),
        }
    }
}

/// Go `failingHandlerRegistry`: hook type "fail" yields `res` or `err`.
fn failing_handler_registry(res: HandlerResult, err: Option<&str>) -> Arc<Registry> {
    let registry = Registry::new();
    let err = err.map(str::to_string);
    registry.register(
        "fail",
        Arc::new(move |_, _| {
            Ok(Box::new(Fixed {
                res: res.clone(),
                err: err.clone(),
            }) as Box<dyn Handler>)
        }),
    );
    Arc::new(registry)
}

fn fail_hook(command: &str) -> Hook {
    Hook {
        r#type: "fail".into(),
        command: command.into(),
        ..Default::default()
    }
}

/// Go `pipelineTestExecutor`.
fn pipeline_executor(event: &EventType, hooks: Vec<Hook>, registry: Arc<Registry>) -> Executor {
    let cfg = config_with_hooks(event, hooks);
    Executor::with_registry(Some(&cfg), "", None, Some(registry))
}

async fn dispatch(exec: &Executor, event: &EventType, mut input: Input) -> HookResult {
    exec.dispatch(&ctx(), event, &mut input).await.unwrap()
}

fn stdout(s: &str) -> HandlerResult {
    HandlerResult {
        stdout: s.into(),
        ..Default::default()
    }
}

fn exit(code: i32) -> HandlerResult {
    HandlerResult {
        exit_code: code,
        ..Default::default()
    }
}

#[tokio::test(start_paused = true)]
async fn hook_failure_policy_matrix() {
    let cases: Vec<(&str, HandlerResult, Option<&str>)> = vec![
        ("execution", HandlerResult::default(), Some("failure")),
        ("timeout", HandlerResult::default(), Some("context deadline exceeded")),
        ("exit 1", exit(1), None),
        ("missing dependency", exit(127), None),
        ("malformed JSON", stdout(r#"{"decision":"#), None),
        ("bad decision", stdout(r#"{"decision":"blok"}"#), None),
        (
            "bad permission",
            stdout(r#"{"hook_specific_output":{"permission_decision":"alow"}}"#),
            None,
        ),
    ];
    for event in [
        EventType::PRE_TOOL_USE,
        EventType::TOOL_GUARD,
        EventType::TOOL_INPUT_TRANSFORM,
        EventType::BEFORE_LLM_CALL,
    ] {
        for policy in ["", "warn", "ignore", "block"] {
            for (name, res, err) in &cases {
                let label = format!("{event}/{policy}/{name}");
                let hook = Hook {
                    on_error: policy.into(),
                    ..fail_hook("test")
                };
                let exec = pipeline_executor(&event, vec![hook], failing_handler_registry(res.clone(), *err));
                let r = dispatch(&exec, &event, Input::default()).await;
                let blocked = event_contract(&event).fail_closed || policy == "block";
                assert_eq!(r.allowed, !blocked, "{label}: {r:?}");
                if blocked {
                    assert_eq!(r.exit_code, -1, "{label}");
                    assert!(r.message.contains(&format!("{event} hook failed")), "{label}: {r:?}");
                    assert!(r.message.contains(r#"hook "test""#), "{label}: {r:?}");
                } else if policy == "ignore" {
                    assert!(r.system_message.is_empty(), "{label}: {r:?}");
                } else {
                    assert!(r.system_message.contains("hook failed"), "{label}: {r:?}");
                }
            }
        }
    }
}

/// Captures span fields and event fields as `name=value` lines (stands in
/// for Go's slog buffer and in-memory OTel exporter).
#[derive(Clone, Default)]
struct Capture {
    spans: Arc<Mutex<String>>,
    events: Arc<Mutex<String>>,
    next_id: Arc<AtomicU64>,
}

struct Lines<'a>(&'a mut String);

impl Visit for Lines<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        let _ = writeln!(self.0, "{}={value}", field.name());
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let _ = writeln!(self.0, "{}={value:?}", field.name());
    }
}

impl Subscriber for Capture {
    fn register_callsite(&self, _: &'static Metadata<'static>) -> Interest {
        Interest::always()
    }
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, span: &Attributes<'_>) -> Id {
        span.record(&mut Lines(&mut self.spans.lock().unwrap()));
        Id::from_u64(self.next_id.fetch_add(1, Ordering::SeqCst) + 1)
    }
    fn record(&self, _: &Id, values: &Record<'_>) {
        values.record(&mut Lines(&mut self.spans.lock().unwrap()));
    }
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        event.record(&mut Lines(&mut self.events.lock().unwrap()));
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

const SECRET: &str = "plain-sensitive-value-4821";

fn secret_input(hidden: bool) -> Input {
    let mut tool_input = Map::new();
    tool_input.insert("description".into(), json!(SECRET));
    Input {
        tool_name: "create_todo".into(),
        tool_input,
        tool_input_hidden: hidden,
        ..Default::default()
    }
}

// Current-thread runtime: the thread-local subscriber sees every event.
#[tokio::test]
async fn hidden_tool_input_withholds_hook_errors() {
    let registry = registry_with("quote", |_, input, _| {
        anyhow::bail!("invalid description {}", input.tool_input["description"])
    });
    // tool_input_transform runs its hooks in a pipeline, tool_guard concurrently.
    for event in [EventType::TOOL_INPUT_TRANSFORM, EventType::TOOL_GUARD] {
        for policy in ["warn", "block"] {
            for hidden in [true, false] {
                let label = format!("{event}/{policy}/hidden={hidden}");
                let capture = Capture::default();
                let _guard = tracing::subscriber::set_default(capture.clone());
                let hook = Hook {
                    on_error: policy.into(),
                    ..builtin("quote", &[])
                };
                let exec = pipeline_executor(&event, vec![hook], registry.clone());
                let r = dispatch(&exec, &event, secret_input(hidden)).await;
                let blocked = event_contract(&event).fail_closed || policy == "block";
                assert_eq!(r.allowed, !blocked, "{label}: the failure keeps its verdict");
                let logs = capture.events.lock().unwrap().clone();
                if hidden {
                    assert!(logs.contains("error withheld"), "{label}: {logs}");
                    let all = format!("{logs}{}{}", r.message, r.system_message);
                    assert!(!all.contains(SECRET), "{label}: {all}");
                } else {
                    assert!(logs.contains(SECRET), "{label}: a visible input keeps its diagnostics");
                }
            }
        }
    }
}

// Adapted: the Rust span never carries hook text (Go adds message/context
// attributes only under GenAI content capture, which is not ported), so only
// the hidden half and the recorded verdict are checked.
#[tokio::test]
async fn hidden_tool_input_keeps_hook_text_off_the_span() {
    let registry = registry_with("deny", |_, input, _| {
        let d = input.tool_input["description"].to_string();
        Ok(Some(Output {
            decision: DECISION_BLOCK_VALUE.into(),
            reason: format!("no todo {d}"),
            system_message: format!("denied {d}"),
            hook_specific_output: Some(HookSpecificOutput {
                permission_decision: Decision::DENY,
                permission_decision_reason: format!("deny {d}"),
                ..Default::default()
            }),
            ..Default::default()
        }))
    });
    for event in [EventType::TOOL_INPUT_TRANSFORM, EventType::TOOL_GUARD] {
        let capture = Capture::default();
        let _guard = tracing::subscriber::set_default(capture.clone());
        let exec = pipeline_executor(&event, vec![builtin("deny", &[])], registry.clone());
        let r = dispatch(&exec, &event, secret_input(true)).await;
        assert!(!r.allowed, "{event}");
        let spans = capture.spans.lock().unwrap().clone();
        assert!(
            spans.contains("cagent.hook.allowed=false"),
            "{event}: the span keeps the verdict: {spans}"
        );
        assert!(!spans.contains(SECRET), "{event}: {spans}");
    }
}

#[test]
fn strict_hook_output_protocol() {
    for (name, out, strict, fail) in [
        ("plain compatibility", "context", false, false),
        ("strict plain", "context", true, true),
        ("empty", "", true, false),
        ("JSON", "{}", true, false),
        ("unknown field", r#"{"unknown_field":false}"#, true, true),
        (
            "unknown nested field",
            r#"{"hook_specific_output":{"updated_inpu":{}}}"#,
            true,
            true,
        ),
        ("multiple objects", "{} {}", false, true),
        ("JSON log suffix", "{} done", false, true),
        ("array", "[]", true, true),
        ("null", "null", true, true),
    ] {
        let res = parse_stdout_json(out, strict);
        assert_eq!(res.is_err(), fail, "{name}: {res:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn strict_hook_rejects_wrong_event_and_unsupported_output() {
    for out in [
        r#"{"hook_specific_output":{"hook_event_name":"stop"}}"#,
        r#"{"hook_specific_output":{"updated_input":{"cmd":"rewrite"}}}"#,
    ] {
        let hook = Hook {
            strict_output: true,
            ..fail_hook("guard")
        };
        let exec = pipeline_executor(
            &EventType::TOOL_GUARD,
            vec![hook],
            failing_handler_registry(stdout(out), None),
        );
        let r = dispatch(&exec, &EventType::TOOL_GUARD, Input::default()).await;
        assert!(!r.allowed, "{out}");
        assert_eq!(r.modified_input, None, "{out}");
    }
}

#[tokio::test(start_paused = true)]
async fn unsupported_block_outputs_warn() {
    for res in [
        exit(2),
        stdout(r#"{"decision":"block"}"#),
        stdout(r#"{"continue":false}"#),
        stdout(r#"{"hook_specific_output":{"permission_decision":"deny"}}"#),
    ] {
        let label = format!("{res:?}");
        let cfg = config_with_flat_hook(&EventType::STOP, fail_hook("stop"));
        let exec = Executor::with_registry(Some(&cfg), "", None, Some(failing_handler_registry(res, None)));
        let r = dispatch(&exec, &EventType::STOP, Input::default()).await;
        assert!(r.allowed, "{label}");
        assert!(!r.system_message.is_empty(), "{label}");
    }
}

#[test]
fn output_event_name_is_compatibility_metadata() {
    let out = Output {
        hook_specific_output: Some(HookSpecificOutput {
            hook_event_name: EventType::TURN_START,
            additional_context: "context".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    validate_output(&EventType::SESSION_START, &out, false).unwrap();
    assert!(validate_output(&EventType::SESSION_START, &out, true).is_err());
}

#[tokio::test(start_paused = true)]
async fn invalid_dispatch_input() {
    // Go also rejects a nil *Input; dispatch takes `&mut Input`, so it cannot be null.
    let cfg = config_with_flat_hook(&EventType::PRE_TOOL_USE, cmd_hook("true"));
    let exec = Executor::new(Some(&cfg), "", None);
    let err = exec
        .dispatch(&ctx(), &EventType::new("unknown"), &mut Input::default())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("unknown hook event"), "{err}");
}
