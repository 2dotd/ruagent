//! Port of `pkg/hooks/pipeline_test.go`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::chat::{Message, MessageRole};
use ruagent_core::context::Context;
use ruagent_core::tools::DocumentContent;
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use super::helpers::*;
use crate::config::{event_contract, Config, Hook, MatcherConfig};
use crate::executor::Executor;
use crate::handler::{builtin_fn, Handler, HandlerEnv, HandlerResult, Registry};
use crate::types::{EventType, HookSpecificOutput, Input, Output};

/// Go `pipelineHandlerFunc`: a handler backed by a sync closure over the raw input.
pub(super) type HandlerFn = Arc<dyn Fn(&[u8]) -> anyhow::Result<HandlerResult> + Send + Sync>;

pub(super) struct FnHandler(pub HandlerFn);

#[async_trait]
impl Handler for FnHandler {
    async fn run(&self, _: &Context, input: &[u8]) -> anyhow::Result<HandlerResult> {
        (self.0)(input)
    }
}

/// Go `pipelineTestExecutor`. The temp dir must outlive the executor.
pub(super) fn pipeline_test_executor(
    event: &EventType,
    hooks: Vec<Hook>,
    registry: Arc<Registry>,
) -> (Executor, tempfile::TempDir) {
    assert!(
        [
            EventType::PRE_TOOL_USE,
            EventType::BEFORE_LLM_CALL,
            EventType::TOOL_RESPONSE_TRANSFORM,
            EventType::TOOL_INPUT_TRANSFORM,
            EventType::TOOL_GUARD,
        ]
        .contains(event),
        "unexpected event: {event}"
    );
    let dir = tempfile::tempdir().unwrap();
    let cfg = config_with_hooks(event, hooks);
    let exec = Executor::with_registry(Some(&cfg), dir.path().to_str().unwrap(), None, Some(registry));
    (exec, dir)
}

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        other => panic!("not an object: {other}"),
    }
}

fn echo(json: &str) -> Hook {
    cmd_hook(&format!("echo '{json}'"))
}

fn updated_input(cmd: String) -> Output {
    Output {
        hook_specific_output: Some(HookSpecificOutput {
            updated_input: Some(obj(json!({ "cmd": cmd }))),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn str_field<'a>(m: &'a Map<String, Value>, k: &str) -> &'a str {
    m.get(k).and_then(Value::as_str).unwrap_or_default()
}

#[tokio::test]
async fn pipeline_tool_input_patches_compose() {
    let registry = registry_with("append", |_, input, args| {
        assert_eq!(input.tool_input["cwd"], "work");
        Ok(Some(updated_input(format!("{}{}", str_field(&input.tool_input, "cmd"), args[0]))))
    });
    let matcher = |m: &str, hooks: Vec<Hook>| MatcherConfig {
        matcher: m.into(),
        hooks: hooks.into(),
        ..Default::default()
    };
    let cfg = Config {
        pre_tool_use: vec![
            matcher("other", vec![cmd_hook("exit 2")]),
            matcher(
                "shell",
                vec![
                    echo(r#"{"hook_specific_output":{"updated_input":{"cmd":"ls"}}}"#),
                    builtin("append", &[" -l"]),
                ],
            ),
            matcher("*", vec![builtin("append", &[" -h"])]),
        ]
        .into(),
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let exec = Executor::with_registry(Some(&cfg), dir.path().to_str().unwrap(), None, Some(registry));
    let original = obj(json!({"cmd": "original", "cwd": "work", "nested": {"keep": true}}));
    let mut input = Input {
        tool_name: "shell".into(),
        tool_input: original.clone(),
        ..Default::default()
    };

    let r = exec.dispatch(&ctx(), &EventType::PRE_TOOL_USE, &mut input).await.unwrap();
    assert!(r.allowed, "{r:?}");
    assert_eq!(
        r.modified_input,
        Some(obj(json!({"cmd": "ls -l -h", "cwd": "work", "nested": {"keep": true}})))
    );
    assert_eq!(original["cmd"], "original");
    assert_eq!(input.tool_input, original);
}

#[tokio::test]
async fn pipeline_messages_compose() {
    let registry = registry_with("append", |_, input, args| {
        let mut msgs = input.messages.clone();
        msgs[0].content += &args[0];
        Ok(Some(Output {
            hook_specific_output: Some(HookSpecificOutput {
                updated_messages: Some(msgs),
                ..Default::default()
            }),
            ..Default::default()
        }))
    });
    register(&registry, "empty", |_, input, _| {
        assert_eq!(input.messages[0].content, "original-a-b");
        Ok(Some(Output {
            hook_specific_output: Some(HookSpecificOutput {
                updated_messages: Some(Vec::new()),
                ..Default::default()
            }),
            ..Default::default()
        }))
    });
    let cfg = config_with_hooks(
        &EventType::BEFORE_LLM_CALL,
        vec![
            builtin("append", &["-a"]),
            echo("{}"),
            builtin("append", &["-b"]),
            builtin("empty", &[]),
        ],
    );
    let dir = tempfile::tempdir().unwrap();
    let exec = Executor::with_registry(Some(&cfg), dir.path().to_str().unwrap(), None, Some(registry));
    let mut input = Input {
        messages: vec![Message::new(MessageRole::User, "original")],
        ..Default::default()
    };

    let r = exec.dispatch(&ctx(), &EventType::BEFORE_LLM_CALL, &mut input).await.unwrap();
    let msgs = r.updated_messages.expect("updated messages");
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].content, "original-a-b");
    assert_eq!(input.messages[0].content, "original");
}

#[tokio::test]
async fn pipeline_tool_response_composes_and_preserves_empty_rewrite() {
    for (name, clear, want) in [("append", false, "first-second"), ("clear", true, "")] {
        let registry = registry_with("rewrite", move |_, input, _| {
            assert_eq!(input.tool_response, Some(json!("first")), "{name}");
            let updated = if clear {
                String::new()
            } else {
                format!("{}-second", input.tool_response.as_ref().unwrap().as_str().unwrap())
            };
            Ok(Some(Output {
                hook_specific_output: Some(HookSpecificOutput {
                    updated_tool_response: Some(updated),
                    ..Default::default()
                }),
                ..Default::default()
            }))
        });
        register(&registry, "observe", move |_, input, _| {
            assert_eq!(input.tool_response, Some(json!(want)), "{name}");
            Ok(None)
        });
        let (exec, _dir) = pipeline_test_executor(
            &EventType::TOOL_RESPONSE_TRANSFORM,
            vec![
                echo(r#"{"hook_specific_output":{"updated_tool_response":"first"}}"#),
                builtin("rewrite", &[]),
                builtin("observe", &[]),
            ],
            registry,
        );
        let mut input = Input {
            tool_name: "shell".into(),
            tool_response: Some(json!("original")),
            ..Default::default()
        };
        let r = exec
            .dispatch(&ctx(), &EventType::TOOL_RESPONSE_TRANSFORM, &mut input)
            .await
            .unwrap();
        assert_eq!(r.updated_tool_response.as_deref(), Some(want), "{name}");
        assert_eq!(input.tool_response, Some(json!("original")), "{name}");
    }
}

#[tokio::test(start_paused = true)]
async fn pipeline_tool_documents_compose() {
    let registry = registry_with("rewrite", |_, input, _| {
        assert_eq!(input.tool_documents.len(), 1);
        assert_eq!(input.tool_documents[0].name, "notes.md");
        Ok(Some(Output {
            hook_specific_output: Some(HookSpecificOutput {
                updated_tool_documents: Some(vec![DocumentContent {
                    name: "redacted.md".into(),
                    mime_type: "text/markdown".into(),
                    text: "[REDACTED]".into(),
                    ..Default::default()
                }]),
                ..Default::default()
            }),
            ..Default::default()
        }))
    });
    register(&registry, "observe", |_, input, _| {
        assert_eq!(input.tool_documents.len(), 1);
        assert_eq!(input.tool_documents[0].name, "redacted.md");
        Ok(None)
    });
    let (exec, _dir) = pipeline_test_executor(
        &EventType::TOOL_RESPONSE_TRANSFORM,
        vec![builtin("rewrite", &[]), builtin("observe", &[])],
        registry,
    );
    let mut input = Input {
        tool_name: "mcp_fetch".into(),
        tool_documents: vec![DocumentContent {
            name: "notes.md".into(),
            text: "secret".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let r = exec
        .dispatch(&ctx(), &EventType::TOOL_RESPONSE_TRANSFORM, &mut input)
        .await
        .unwrap();
    let docs = r.updated_tool_documents.expect("updated documents");
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].name, "redacted.md");
    assert_eq!(input.tool_documents[0].name, "notes.md", "caller input must not be mutated");
}

#[tokio::test]
async fn pipeline_tool_input_empty_patch() {
    for original in [Map::new(), obj(json!({"cmd": "original", "cwd": "work"}))] {
        let cfg = config_with_hooks(
            &EventType::PRE_TOOL_USE,
            vec![echo(r#"{"hook_specific_output":{"updated_input":{}}}"#)],
        );
        let dir = tempfile::tempdir().unwrap();
        let exec = Executor::new(Some(&cfg), dir.path().to_str().unwrap(), None);
        let mut input = Input {
            tool_input: original.clone(),
            ..Default::default()
        };
        let r = exec.dispatch(&ctx(), &EventType::PRE_TOOL_USE, &mut input).await.unwrap();
        let got = r.modified_input.expect("modified input");
        assert_eq!(got.len(), original.len());
        for (k, v) in &original {
            assert_eq!(&got[k], v);
        }
    }
}

const REWRITE_EVENTS: [EventType; 4] = [
    EventType::PRE_TOOL_USE,
    EventType::BEFORE_LLM_CALL,
    EventType::TOOL_RESPONSE_TRANSFORM,
    EventType::TOOL_INPUT_TRANSFORM,
];

#[tokio::test]
async fn pipeline_no_rewrite() {
    for event in REWRITE_EVENTS {
        let (exec, _dir) = pipeline_test_executor(&event, vec![echo("{}")], Arc::new(Registry::new()));
        let mut input = Input {
            tool_input: obj(json!({"cmd": "original"})),
            ..Default::default()
        };
        let r = exec.dispatch(&ctx(), &event, &mut input).await.unwrap();
        assert!(r.modified_input.is_none(), "{event}");
        assert!(r.updated_messages.is_none(), "{event}");
        assert!(r.updated_tool_response.is_none(), "{event}");
        assert!(r.updated_tool_documents.is_none(), "{event}");
    }
}

#[tokio::test]
async fn pipeline_failures_keep_prior_rewrite_and_run_remaining_hooks() {
    let cases: [(&str, HandlerResult, Option<&str>, &str, bool); 4] = [
        ("execution error", HandlerResult::default(), Some("failed"), "block", true),
        ("canceled", HandlerResult::default(), Some("context canceled"), "block", true),
        (
            "nonblocking exit",
            HandlerResult {
                exit_code: 1,
                ..Default::default()
            },
            None,
            "",
            false,
        ),
        (
            "blocking exit",
            HandlerResult {
                exit_code: 2,
                ..Default::default()
            },
            None,
            "",
            true,
        ),
    ];
    for event in REWRITE_EVENTS {
        for (name, result, err, on_error, blocked) in cases.clone() {
            let label = format!("{event}/{name}");
            let exit_code = result.exit_code;
            let registry = Registry::new();
            let last_ran = Arc::new(AtomicBool::new(false));
            let ran = last_ran.clone();
            let label2 = label.clone();
            registry.register(
                "test",
                Arc::new(move |_: &HandlerEnv, hook: &Hook| {
                    let (ran, result, label) = (ran.clone(), result.clone(), label2.clone());
                    let is_last = hook.command == "last";
                    let f: HandlerFn = Arc::new(move |data: &[u8]| {
                        let input: Input = serde_json::from_slice(data)?;
                        if is_last {
                            ran.store(true, Ordering::SeqCst);
                            assert_eq!(input.tool_input["cmd"], "first", "{label}");
                            assert_eq!(input.messages[0].content, "first", "{label}");
                            assert_eq!(input.tool_response, Some(json!("first")), "{label}");
                            return Ok(HandlerResult::default());
                        }
                        let mut res = result.clone();
                        res.output = Some(Output {
                            hook_specific_output: Some(HookSpecificOutput {
                                updated_input: Some(obj(json!({"cmd": "discarded"}))),
                                updated_messages: Some(vec![Message::new(MessageRole::User, "discarded")]),
                                updated_tool_response: Some("discarded".into()),
                                ..Default::default()
                            }),
                            ..Default::default()
                        });
                        match err {
                            Some(e) => Err(anyhow::anyhow!("{e}")),
                            None => Ok(res),
                        }
                    });
                    Ok(Box::new(FnHandler(f)) as Box<dyn Handler>)
                }),
            );
            let hook = |command: &str, on_error: &str| Hook {
                r#type: "test".into(),
                command: command.into(),
                on_error: on_error.into(),
                ..Default::default()
            };
            // Rust chat.Message requires a role on the wire (Go defaults it to "").
            let (exec, _dir) = pipeline_test_executor(
                &event,
                vec![
                    echo(
                        r#"{"hook_specific_output":{"updated_input":{"cmd":"first"},"updated_messages":[{"role":"user","content":"first"}],"updated_tool_response":"first"}}"#,
                    ),
                    hook("fail", on_error),
                    hook("last", ""),
                ],
                Arc::new(registry),
            );
            let mut input = Input {
                tool_input: obj(json!({"cmd": "first"})),
                messages: vec![Message::new(MessageRole::User, "first")],
                tool_response: Some(json!("first")),
                ..Default::default()
            };
            let r = exec.dispatch(&ctx(), &event, &mut input).await.unwrap();
            assert!(last_ran.load(Ordering::SeqCst), "{label}");
            let c = event_contract(&event);
            let blocked = blocked && c.can_block || exit_code == 1 && c.fail_closed;
            assert_eq!(r.allowed, !blocked, "{label}: {r:?}");
            if event == EventType::PRE_TOOL_USE || event == EventType::TOOL_INPUT_TRANSFORM {
                assert_eq!(r.modified_input.as_ref().unwrap()["cmd"], "first", "{label}");
            } else if event == EventType::BEFORE_LLM_CALL {
                let msgs = r.updated_messages.as_ref().expect(&label);
                assert_eq!(msgs.len(), 1, "{label}");
                assert_eq!(msgs[0].content, "first", "{label}");
            } else {
                assert_eq!(r.updated_tool_response.as_deref(), Some("first"), "{label}");
            }
        }
    }
}

// Go TestPipelineInvalidRewritePreservesDenyAndInput: skipped, it needs a
// non-serializable value (a Go chan) and serde_json::Value always serializes.

#[tokio::test(start_paused = true)]
async fn non_transform_events_remain_concurrent() {
    for event in [
        EventType::SESSION_START,
        EventType::PERMISSION_REQUEST,
        EventType::BEFORE_COMPACTION,
        EventType::PRE_TOOL_USE_PRE_YOLO,
        EventType::TOOL_GUARD,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let c = ctx();
        let deadline = c.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            deadline.cancel();
        });
        let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let release = CancellationToken::new();
        {
            let (release, c) = (release.clone(), c.clone());
            tokio::spawn(async move {
                for _ in 0..2 {
                    tokio::select! {
                        _ = started_rx.recv() => {}
                        _ = c.cancelled() => return,
                    }
                }
                release.cancel();
            });
        }
        let registry = Registry::new();
        let label = event.to_string();
        registry
            .register_builtin(
                "wait",
                builtin_fn(move |ctx: Context, input: Input, args: Vec<String>| {
                    let (started, release, label) = (started_tx.clone(), release.clone(), label.clone());
                    async move {
                        let _ = started.send(());
                        tokio::select! {
                            _ = release.cancelled() => {}
                            _ = ctx.cancelled() => anyhow::bail!("context canceled"),
                        }
                        assert_eq!(input.tool_input["cmd"], "original", "{label}");
                        let a = args[0].clone();
                        Ok(Some(Output {
                            hook_specific_output: Some(HookSpecificOutput {
                                updated_input: Some(obj(json!({"cmd": a}))),
                                summary: a.clone(),
                                additional_context: a,
                                ..Default::default()
                            }),
                            ..Default::default()
                        }))
                    }
                }),
            )
            .unwrap();
        let hooks = || vec![builtin("wait", &["first"]), builtin("wait", &["second"])];
        let mut cfg = Config::default();
        add_hooks(&mut cfg, &EventType::SESSION_START, hooks());
        add_hooks(&mut cfg, &EventType::BEFORE_COMPACTION, hooks());
        add_hooks(&mut cfg, &EventType::PERMISSION_REQUEST, hooks());
        add_hooks(&mut cfg, &EventType::TOOL_GUARD, hooks());
        cfg.pre_tool_use.0.push(MatcherConfig {
            preempt_yolo: Some(true),
            hooks: hooks().into(),
            ..Default::default()
        });
        let exec = Executor::with_registry(
            Some(&cfg),
            dir.path().to_str().unwrap(),
            None,
            Some(Arc::new(registry)),
        );
        let mut input = Input {
            tool_input: obj(json!({"cmd": "original"})),
            ..Default::default()
        };
        let r = exec.dispatch(&c, &event, &mut input).await.unwrap();
        assert!(!c.is_cancelled(), "{event}: both hooks must start before either finishes");
        if event_contract(&event).context {
            assert_eq!(r.additional_context, "first\nsecond", "{event}");
        } else {
            assert!(r.additional_context.is_empty(), "{event}");
        }
        assert!(r.modified_input.is_none(), "{event}");
        if event == EventType::BEFORE_COMPACTION {
            assert_eq!(r.summary, "first");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn pipeline_timeout_does_not_cancel_next_hook() {
    let registry = Registry::new();
    register_wait(&registry, "timeout");
    let ran = Arc::new(AtomicBool::new(false));
    let ran2 = ran.clone();
    registry
        .register_builtin(
            "next",
            builtin_fn(move |ctx: Context, input: Input, _| {
                let ran = ran2.clone();
                async move {
                    ran.store(true, Ordering::SeqCst);
                    assert!(!ctx.is_cancelled());
                    assert_eq!(input.tool_input["cmd"], "original");
                    Ok(Some(updated_input("next".into())))
                }
            }),
        )
        .unwrap();
    let timed = |name: &str| Hook {
        timeout: 1,
        ..builtin(name, &[])
    };
    let cfg = config_with_hooks(&EventType::PRE_TOOL_USE, vec![timed("timeout"), timed("next")]);
    let exec = Executor::with_registry(Some(&cfg), "", None, Some(Arc::new(registry)));
    let mut input = Input {
        tool_input: obj(json!({"cmd": "original"})),
        ..Default::default()
    };
    let r = exec.dispatch(&ctx(), &EventType::PRE_TOOL_USE, &mut input).await.unwrap();
    assert!(ran.load(Ordering::SeqCst));
    assert!(!r.allowed);
    assert!(r.message.contains("timed out"), "{}", r.message);
    assert_eq!(r.modified_input.unwrap()["cmd"], "next");
}

#[cfg(feature = "hook-templates")]
#[tokio::test]
async fn pipeline_model_judge_sees_rewritten_input() {
    use crate::config::HOOK_TYPE_MODEL;
    use crate::model_handler::{new_model_factory, ModelClient, SHAPE_PRE_TOOL_USE_DECISION};
    use crate::types::Decision;

    let client = FakeClient::replying(r#"{"decision":"ask","reason":"review rewritten command"}"#);
    let registry = Registry::new();
    registry.register(
        HOOK_TYPE_MODEL,
        new_model_factory(Some(client.clone() as Arc<dyn ModelClient>)),
    );
    let (exec, _dir) = pipeline_test_executor(
        &EventType::PRE_TOOL_USE,
        vec![
            echo(r#"{"hook_specific_output":{"updated_input":{"cmd":"rewritten"}}}"#),
            Hook {
                r#type: HOOK_TYPE_MODEL.into(),
                model: "test/judge".into(),
                prompt: "{{ .ToolInput.cmd }}".into(),
                schema: SHAPE_PRE_TOOL_USE_DECISION.into(),
                ..Default::default()
            },
        ],
        Arc::new(registry),
    );
    let mut input = Input {
        tool_input: obj(json!({"cmd": "original"})),
        ..Default::default()
    };
    let r = exec.dispatch(&ctx(), &EventType::PRE_TOOL_USE, &mut input).await.unwrap();
    assert_eq!(client.seen().user, "rewritten");
    assert_eq!(r.decision, Decision::ASK);
    assert_eq!(r.decision_reason, "review rewritten command");
}
