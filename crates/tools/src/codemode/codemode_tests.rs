//! Important-path tests from `codemode_test.go`, `exec_test.go`,
//! `console_test.go` and `functions_test.go`: the tool descriptor and its
//! exclusions, script semantics (promises, parallel calls, failures,
//! cancellation, console), the TypeScript declarations, and degraded start.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ruagent_core::tools::NoopRuntime;
use serde_json::Map;
use tokio::sync::Notify;

use super::*;
use crate::handler::new_handler;

/// Go `testToolSet`.
struct TestToolSet {
    tools: Vec<Tool>,
    start_err: Option<&'static str>,
    starts: AtomicUsize,
}

fn ts(tools: Vec<Tool>) -> Arc<dyn ToolSet> {
    Arc::new(TestToolSet {
        tools,
        start_err: None,
        starts: AtomicUsize::new(0),
    })
}

#[async_trait]
impl ToolSet for TestToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        Ok(self.tools.clone())
    }
    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Startable, Self)
    }
}

#[async_trait]
impl Startable for TestToolSet {
    async fn start(&self, _: &Context) -> Result<()> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        match self.start_err {
            Some(e) => Err(Error::Other(anyhow::anyhow!(e))),
            None => Ok(()),
        }
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        Ok(())
    }
}

fn tool(
    name: &str,
    f: impl Fn(Map<String, Value>) -> std::result::Result<String, String> + Send + Sync + 'static,
) -> Tool {
    let f = Arc::new(f);
    Tool {
        name: name.into(),
        parameters: json!({"type": "object", "properties": {"message": {"type": "string"}}}),
        handler: Some(new_handler(
            Value::Null,
            move |_ctx, a: Map<String, Value>| {
                let f = f.clone();
                async move {
                    match f(a) {
                        Ok(s) => Ok(ToolCallResult::success(s)),
                        Err(e) => Err(Error::Other(anyhow::anyhow!(e))),
                    }
                }
            },
        )),
        ..Default::default()
    }
}

fn echo() -> Tool {
    tool("echo", |a| {
        Ok(a.get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    })
}

fn fail() -> Tool {
    tool("fail", |_| {
        Err("assert.AnError general error for testing".into())
    })
}

async fn run(set: &Arc<CodeModeToolSet>, script: &str) -> ScriptResult {
    let tools = set.tools(&Context::background()).await.unwrap();
    let call = ruagent_core::tools::ToolCall::function(
        "1",
        TOOL_NAME_RUN_TOOLS_WITH_JAVASCRIPT,
        json!({"script": script}).to_string(),
    );
    let r = tools[0]
        .handler
        .clone()
        .unwrap()
        .call(&Context::background(), &call, &NoopRuntime)
        .await
        .unwrap();
    serde_json::from_str(&r.output).unwrap()
}

/// Go `TestCodeModeTool_Tools`, `_RuntimeHandledToolsStayDirect`, `_RepeatableToolsStayDirect`.
#[tokio::test]
async fn tools_descriptor_and_direct_exclusions() {
    let handoff = Tool {
        name: "transfer_task".into(),
        runtime_handler: "transfer_task".into(),
        ..Default::default()
    };
    let repeat = Tool {
        name: "poll".into(),
        allow_repeated_calls: true,
        ..Default::default()
    };
    let todo = Tool {
        name: "todo_write".into(),
        category: "todo".into(),
        ..Default::default()
    };
    let set = wrap(vec![ts(vec![echo(), handoff, repeat, todo])]);
    let tools = set.tools(&Context::background()).await.unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "run_tools_with_javascript",
            "transfer_task",
            "poll",
            "todo_write"
        ]
    );
    let t = &tools[0];
    assert_eq!(
        (t.category.as_str(), t.annotations.title.as_str()),
        ("code mode", "Run tools with Javascript")
    );
    assert!(t
        .description
        .starts_with("Run a Javascript script to call MCP tools."));
    assert!(
        t.description
            .contains("declare function Echo(args: EchoInput): Promise<EchoOutput>;"),
        "{}",
        t.description
    );
    assert!(!t.description.contains("TransferTask") && !t.description.contains("TodoWrite"));
    assert_eq!(t.parameters["required"], json!(["script"]));
    assert_eq!(
        crate::named::get_name(&(set.clone() as Arc<dyn ToolSet>)),
        "code_mode"
    );
}

/// Go `TestRunJavascript_Promises`.
#[tokio::test]
async fn promises_rows() {
    let unavailable = Tool {
        name: "unavailable".into(),
        ..Default::default()
    };
    let set = wrap(vec![ts(vec![echo(), fail(), unavailable])]);
    let rows = [
        (
            "sequential awaits",
            r#"const a = await Echo({message: "hello"}); return await echo({message: a + " world"});"#,
            "hello world",
            false,
        ),
        (
            "then callback",
            r#"return echo({message: "hello"}).then(value => value + " world");"#,
            "hello world",
            false,
        ),
        (
            "caught rejection",
            r#"try { await fail(); } catch (e) { return "caught: " + e.message; }"#,
            "caught: assert.AnError",
            false,
        ),
        (
            "all settled",
            r#"const results = await Promise.allSettled([fail(), echo({message: "ok"})]); return results.map(r => r.status).join(",");"#,
            "rejected,fulfilled",
            false,
        ),
        (
            "all rejection",
            r#"return await Promise.all([fail(), echo({message: "ok"})]);"#,
            "assert.AnError",
            true,
        ),
        (
            "unhandled rejection",
            r#"fail(); return "ignored";"#,
            "unhandled Promise rejection",
            true,
        ),
        (
            "unavailable handler",
            "return await unavailable();",
            r#"tool "unavailable" is not available in code mode"#,
            true,
        ),
        (
            "unsettleable promise",
            "return new Promise(() => {});",
            "no pending tool calls",
            true,
        ),
    ];
    for (name, script, want, failed) in rows {
        let r = run(&set, script).await;
        assert!(r.value.contains(want), "{name}: {r:?}");
        if !failed {
            assert!(r.tool_calls.is_empty(), "{name}: success omits tool calls");
        }
        if name == "all rejection" {
            assert_eq!(r.tool_calls.len(), 2, "{name}");
            assert_eq!(r.tool_calls[1].result, "ok");
        }
    }
}

/// Go `TestRunJavascript_ParallelTools`: both calls are in flight at once.
#[tokio::test]
async fn parallel_tools() {
    let first_started = Arc::new(Notify::new());
    let second_done = Arc::new(Notify::new());
    let (fs, sd) = (first_started.clone(), second_done.clone());
    let first = Tool {
        name: "first".into(),
        handler: Some(new_handler(
            Value::Null,
            move |_ctx, _a: Map<String, Value>| {
                let (fs, sd) = (fs.clone(), sd.clone());
                async move {
                    fs.notify_one();
                    sd.notified().await;
                    Ok(ToolCallResult::success("first"))
                }
            },
        )),
        ..Default::default()
    };
    let (fs, sd) = (first_started.clone(), second_done.clone());
    let second = Tool {
        name: "second".into(),
        handler: Some(new_handler(
            Value::Null,
            move |_ctx, _a: Map<String, Value>| {
                let (fs, sd) = (fs.clone(), sd.clone());
                async move {
                    fs.notified().await;
                    sd.notify_one();
                    Ok(ToolCallResult::success("second"))
                }
            },
        )),
        ..Default::default()
    };
    let set = wrap(vec![ts(vec![first, second])]);
    let script = r#"
 const a = first();
 const b = Second();
 if (!(a instanceof Promise) || !(b instanceof Promise)) throw new Error("not Promises");
 const results = await Promise.all([a, b]);
 console.log(results.join(","));
 throw new Error("forced failure");
 "#;
    let r = tokio::time::timeout(Duration::from_secs(5), run(&set, script))
        .await
        .expect("calls must run concurrently");
    assert!(r.value.contains("forced failure"), "{r:?}");
    assert_eq!(r.stdout, "first,second\n");
    let calls: Vec<(&str, &str)> = r
        .tool_calls
        .iter()
        .map(|c| (c.name.as_str(), c.result.as_str()))
        .collect();
    assert_eq!(calls, [("first", "first"), ("second", "second")]);
}

/// Go `TestRunJavascript_Cancellation`.
#[tokio::test]
async fn cancellation() {
    let ctx = Context::background().child();
    let c2 = ctx.clone();
    let wait = Tool {
        name: "wait".into(),
        handler: Some(new_handler(
            Value::Null,
            move |tctx: Context, _a: Map<String, Value>| {
                let c2 = c2.clone();
                async move {
                    c2.cancel.cancel();
                    tctx.cancelled().await;
                    Err(Error::Cancelled)
                }
            },
        )),
        ..Default::default()
    };
    let set = wrap(vec![ts(vec![wait])]);
    let tools = set.tools(&ctx).await.unwrap();
    let call = ruagent_core::tools::ToolCall::function(
        "1",
        TOOL_NAME_RUN_TOOLS_WITH_JAVASCRIPT,
        json!({"script": "return await wait();"}).to_string(),
    );
    let r = tokio::time::timeout(
        Duration::from_secs(5),
        tools[0]
            .handler
            .clone()
            .unwrap()
            .call(&ctx, &call, &NoopRuntime),
    )
    .await
    .expect("cancelled run must return")
    .unwrap();
    let r: ScriptResult = serde_json::from_str(&r.output).unwrap();
    assert!(r.value.contains("context canceled"), "{r:?}");
}

/// Go `TestConsole_*` and `TestRunJavascript_console`.
#[tokio::test]
async fn console_streams() {
    let set = wrap(vec![ts(vec![])]);
    let r = run(&set, r#"console.debug("d"); console.info("i", 1); console.log({a: 1}); console.trace("t"); console.warn("w"); console.error("e"); return "done";"#).await;
    assert_eq!(r.value, "done");
    assert_eq!(r.stdout, "d\ni 1\nmap[a:1]\nt\nw\n");
    assert_eq!(r.stderr, "e\n");
}

/// Go `TestRunJavascript` / `_no_result` / `_error` and `TestCodeModeTool_SuccessNoToolCalls`.
#[tokio::test]
async fn values_errors_and_success_omits_calls() {
    let set = wrap(vec![ts(vec![echo()])]);
    let r = run(&set, r#"return await echo({message: "hi"});"#).await;
    assert_eq!((r.value.as_str(), r.tool_calls.len()), ("hi", 0));
    assert_eq!(run(&set, "1 + 1;").await.value, "");
    assert_eq!(run(&set, "return 3;").await.value, "3");
    let r = run(&set, "throw new Error('boom');").await;
    assert!(r.value.contains("boom"), "{r:?}");
    let r = run(&set, "this is not js").await;
    assert!(r.value.contains("SyntaxError"), "{r:?}");
}

/// Go `TestCodeModeTool_FailureIncludesToolError` and `_FailureIncludesToolArguments`:
/// null optional arguments are dropped before the call.
#[tokio::test]
async fn failure_includes_tool_error_and_filtered_arguments() {
    let set = wrap(vec![ts(vec![fail()])]);
    let r = run(&set, r#"return await fail({message: "m", extra: null});"#).await;
    assert!(r.value.contains("assert.AnError"), "{r:?}");
    assert_eq!(r.tool_calls.len(), 1);
    let c = &r.tool_calls[0];
    assert_eq!((c.name.as_str(), c.result.as_str()), ("fail", ""));
    assert!(c.error.contains("assert.AnError"));
    assert_eq!(c.arguments, json!({"message": "m"}));
}

/// Go `TestCodeModeTool_PartialStartExposesHealthyTools` and `_TotalStartFailureIsNotPartial`.
#[tokio::test]
async fn partial_and_total_start_failures() {
    let failing = || -> Arc<dyn ToolSet> {
        Arc::new(TestToolSet {
            tools: vec![Tool {
                name: "broken_tool".into(),
                ..Default::default()
            }],
            start_err: Some("assert.AnError"),
            starts: AtomicUsize::new(0),
        })
    };
    let todo = Tool {
        name: "todo_write".into(),
        category: "todo".into(),
        ..Default::default()
    };
    let set = wrap(vec![
        ts(vec![tool("fetch_url", |_| Ok("fetched".into())), todo]),
        failing(),
    ]);
    let e = set.start(&Context::background()).await.unwrap_err();
    assert!(
        crate::errors::find::<PartialStartError>(&e).is_some(),
        "{e}"
    );
    assert!(
        !StartReporter::is_started(&*set).await,
        "degraded wrapper reports unstarted"
    );
    let tools = set.tools(&Context::background()).await.unwrap();
    assert_eq!(
        tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
        ["run_tools_with_javascript", "todo_write"]
    );
    assert!(
        tools[0].description.contains("declare function FetchUrl")
            && !tools[0].description.contains("BrokenTool")
    );
    assert_eq!(
        run(&set, "return await fetch_url();").await.value,
        "fetched"
    );

    let all_bad = wrap(vec![failing(), failing()]);
    let e = all_bad.start(&Context::background()).await.unwrap_err();
    assert!(crate::errors::find::<TotalStartError>(&e).is_some(), "{e}");
    assert!(crate::errors::find::<PartialStartError>(&e).is_none());
}

/// Go `TestToolToTypeScript` and `TestTypeName`.
#[test]
fn typescript_declarations_and_type_names() {
    let t = Tool {
        name: "create_todo".into(),
        description: "Create new todo\n each of them with a description".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "description": {"type": "string", "description": "Description of the todo item"},
                "labels": {"type": ["null", "array"], "items": {"type": "string"}, "description": "Labels to apply"}
            },
            "required": ["description"]
        }),
        output_schema: json!({"type": "string"}),
        ..Default::default()
    };
    assert_eq!(
        tool_to_typescript(&t),
        "/**\n * Create new todo\n * each of them with a description\n */\ninterface CreateTodoInput {\n  // Description of the todo item\n  description: string;\n  // Labels to apply\n  labels?: null | string[];\n}\n\ntype CreateTodoOutput = string;\n\ndeclare function CreateTodo(args: CreateTodoInput): Promise<CreateTodoOutput>;\n"
    );
    for (input, want) in [
        ("create_todo", "CreateTodo"),
        ("search-items", "SearchItems"),
        ("2fa", "Tool2fa"),
        ("---", "Tool"),
        ("über_tool", "ÜberTool"),
    ] {
        assert_eq!(type_name(input), want, "{input}");
    }
}

/// Go `TestToolToTypeScriptRecursiveRef`: a self-referencing `$ref` ends in `unknown`.
#[test]
fn recursive_ref_terminates() {
    let t = Tool {
        name: "tree".into(),
        parameters: json!({
            "type": "object",
            "properties": {"node": {"$ref": "#/$defs/node"}},
            "$defs": {"node": {"type": "object", "properties": {"child": {"$ref": "#/$defs/node"}}}}
        }),
        ..Default::default()
    };
    let d = tool_to_typescript(&t);
    assert!(d.contains("child?: unknown;"), "{d}");
    assert!(d.contains("type TreeOutput = unknown;"), "{d}");
}

