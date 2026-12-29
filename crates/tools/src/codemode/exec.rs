//! Port of `pkg/tools/codemode/{exec,console}.go`: runs a script in a JS VM
//! where every tool is an async function.
//!
//! Go keeps the goja VM on the handler goroutine and settles promises from
//! tool goroutines through a channel. boa's `Context` is `!Send`, so here
//! the VM lives on its own thread and the handler future is the other end:
//! it runs the tool calls (they borrow the request's runtime) and feeds the
//! results back. Deviation: boa has no `Interrupt`, so a cancelled context
//! stops the wait for tool results but cannot break a script stuck in a
//! synchronous loop; that thread runs until the loop ends.
//!
//! Unhandled rejections: boa 0.20 sets `[[PromiseIsHandled]]` only when a
//! handler is attached to an already-rejected promise, so its rejection
//! tracker would report every awaited tool failure. Tool calls instead
//! return a `Promise` subclass whose `then` marks the call handled (`await`,
//! `catch` and the combinators all go through `then` for a subclass). A
//! rejected call that was never handled is Go's "unhandled Promise
//! rejection"; rejections of promises the script derives itself are not
//! tracked.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use boa_engine::builtins::promise::PromiseState;
use boa_engine::object::builtins::{JsFunction, JsPromise};
use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{
    js_string, Context as JsContext, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Source,
};
use futures::stream::{FuturesUnordered, StreamExt};
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolCall, ToolRuntime};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::builtin::shell::script_shell::go_value;

const VM_STACK_SIZE: usize = 32 << 20;

/// Go `ScriptResult`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, serde::Deserialize)]
pub struct ScriptResult {
    pub value: String,
    pub stdout: String,
    pub stderr: String,
    /// Only included on failure.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallInfo>,
}

/// Go `ToolCallInfo`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, serde::Deserialize)]
pub struct ToolCallInfo {
    pub name: String,
    pub arguments: Value,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub result: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// A tool call the script made, sent to the async side.
struct CallRequest {
    index: usize,
    tool: usize,
    args: Map<String, Value>,
}

/// A finished tool call, sent back to the VM thread.
struct Completion {
    index: usize,
    info: ToolCallInfo,
    result: Result<String, String>,
}

thread_local! {
    static STATE: RefCell<VmState> = RefCell::new(VmState::default());
}

/// Per-run VM state; one thread per run, so thread-locals are per-run.
#[derive(Default)]
struct VmState {
    stdout: String,
    stderr: String,
    calls: Vec<ToolCallInfo>,
    /// Per call: resolve and reject, until settled.
    resolvers: Vec<Option<(JsFunction, JsFunction)>>,
    promises: Vec<JsObject>,
    handled: Vec<bool>,
    rejected: Vec<bool>,
    tool_names: Vec<String>,
    requests: Option<tokio::sync::mpsc::UnboundedSender<CallRequest>>,
}

/// The tool-call promise type and the wrapper every tool function is built from.
const PRELUDE: &str = r#"
class __CodeModePromise extends Promise {
  then(onFulfilled, onRejected) {
    __codemode_handled(this);
    return super.then(onFulfilled, onRejected);
  }
}
function __codemode_tool(index) {
  return function (args) {
    let resolve, reject;
    const p = new __CodeModePromise((a, b) => { resolve = a; reject = b; });
    __codemode_call(index, args, resolve, reject, p);
    return p;
  };
}
"#;

/// Go `runJavascript`.
pub async fn run_javascript(
    ctx: &Context,
    rt: &dyn ToolRuntime,
    tools: Vec<Tool>,
    script: String,
) -> ScriptResult {
    let tools: Vec<Tool> = tools
        .into_iter()
        .filter(|t| !t.allow_repeated_calls)
        .collect();
    let names: Vec<String> = tools.iter().map(|t| t.name.clone()).collect();
    let (req_tx, mut req_rx) = tokio::sync::mpsc::unbounded_channel::<CallRequest>();
    let (done_tx, done_rx) = mpsc::channel::<Completion>();
    let (fin_tx, mut fin_rx) = tokio::sync::oneshot::channel::<ScriptResult>();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let cancel = cancel.clone();
        // boa recurses deeply (more so in debug builds); the default 2 MiB
        // thread stack overflows on ordinary scripts.
        let spawned = std::thread::Builder::new()
            .name("codemode-js".into())
            .stack_size(VM_STACK_SIZE)
            .spawn(move || {
                let r = run_vm(&script, names, req_tx, &done_rx, &cancel);
                let _ = fin_tx.send(r);
            });
        if let Err(e) = spawned {
            return ScriptResult {
                value: format!("starting the script runner: {e}"),
                ..Default::default()
            };
        }
    }

    let mut inflight = FuturesUnordered::new();
    let mut cancelled = false;
    loop {
        tokio::select! {
            Some(req) = req_rx.recv() => {
                let tool = &tools[req.tool];
                inflight.push(async move {
                    let (output, filtered, err) = invoke_tool(ctx, rt, tool, req.args).await;
                    let info = ToolCallInfo { name: tool.name.clone(), arguments: Value::Object(filtered), result: output.clone(), error: err.clone().unwrap_or_default() };
                    Completion { index: req.index, info, result: err.map_or(Ok(output), Err) }
                });
            }
            Some(c) = inflight.next(), if !inflight.is_empty() => {
                // Go drops completions once ctx is done; the VM then reports
                // the cancellation instead of the tool's own error.
                if ctx.is_cancelled() {
                    cancel.store(true, Ordering::SeqCst);
                } else {
                    let _ = done_tx.send(c);
                }
            }
            r = &mut fin_rx => {
                return r.unwrap_or_else(|_| ScriptResult { value: "script runner exited unexpectedly".into(), ..Default::default() });
            }
            _ = ctx.cancelled(), if !cancelled => {
                cancelled = true;
                cancel.store(true, Ordering::SeqCst);
            }
        }
    }
}

/// Go `invokeTool`: drops `null` optional arguments, then runs the tool
/// through the runtime's nested-run lane when it has one.
async fn invoke_tool(
    ctx: &Context,
    rt: &dyn ToolRuntime,
    tool: &Tool,
    args: Map<String, Value>,
) -> (String, Map<String, Value>, Option<String>) {
    let Some(handler) = tool.handler.clone() else {
        return (
            String::new(),
            args,
            Some(format!(
                "tool {:?} is not available in code mode",
                tool.name
            )),
        );
    };
    #[derive(serde::Deserialize, Default)]
    struct Req {
        #[serde(default)]
        required: Vec<String>,
    }
    let req: Req = match ruagent_core::schema::convert_schema(&tool.parameters) {
        Ok(r) => r,
        Err(e) => return (String::new(), args, Some(e.to_string())),
    };
    let filtered: Map<String, Value> = args
        .into_iter()
        .filter(|(k, v)| req.required.contains(k) || !v.is_null())
        .collect();
    let call = ToolCall::function(
        format!("codemode_{}", uuid::Uuid::new_v4()),
        &tool.name,
        Value::Object(filtered.clone()).to_string(),
    );
    let result = if rt.supports_tool_runner() {
        rt.run_tool(ctx, call, tool.clone()).await
    } else {
        handler.call(ctx, &call, rt).await
    };
    match result {
        Ok(r) => (r.output, filtered, None),
        Err(e) => (String::new(), filtered, Some(e.to_string())),
    }
}

fn run_vm(
    script: &str,
    names: Vec<String>,
    requests: tokio::sync::mpsc::UnboundedSender<CallRequest>,
    done: &mpsc::Receiver<Completion>,
    cancel: &AtomicBool,
) -> ScriptResult {
    STATE.with_borrow_mut(|s| {
        *s = VmState {
            tool_names: names.clone(),
            requests: Some(requests),
            ..Default::default()
        };
    });
    let outcome = match JsContext::builder().build() {
        Ok(mut js) => {
            let r = evaluate(&mut js, script, &names, done, cancel);
            // GC values must be dropped before the Context that owns them.
            STATE.with_borrow_mut(|s| {
                s.resolvers.clear();
                s.promises.clear();
            });
            drop(js);
            r
        }
        Err(e) => Err(e.to_string()),
    };
    STATE.with_borrow_mut(|s| {
        let (stdout, stderr) = (std::mem::take(&mut s.stdout), std::mem::take(&mut s.stderr));
        match outcome {
            Ok(value) => ScriptResult {
                value,
                stdout,
                stderr,
                tool_calls: Vec::new(),
            },
            // On failure the tool call history helps the model see what went wrong.
            Err(value) => ScriptResult {
                value,
                stdout,
                stderr,
                tool_calls: std::mem::take(&mut s.calls),
            },
        }
    })
}

fn evaluate(
    js: &mut JsContext,
    script: &str,
    names: &[String],
    done: &mpsc::Receiver<Completion>,
    cancel: &AtomicBool,
) -> Result<String, String> {
    install_console(js).map_err(|e| e.to_string())?;
    install_tools(js, names).map_err(|e| e.to_string())?;
    // Top-level await and return.
    let wrapped = format!("(async () => {{\n{script}\n}})()");
    let value = js
        .eval(Source::from_bytes(wrapped.as_bytes()))
        .map_err(|e| e.to_string())?;
    js.run_jobs();
    let promise = value
        .as_object()
        .cloned()
        .and_then(|o| JsPromise::from_object(o).ok())
        .ok_or("script did not produce a Promise")?;

    while pending() > 0 {
        if cancel.load(Ordering::SeqCst) {
            return Err("context canceled".into());
        }
        let c = match done.recv_timeout(Duration::from_millis(50)) {
            Ok(c) => c,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("context canceled".into()),
        };
        let resolvers = STATE.with_borrow_mut(|s| {
            s.calls[c.index] = c.info;
            s.rejected[c.index] = c.result.is_err();
            s.resolvers[c.index].take()
        });
        let Some((resolve, reject)) = resolvers else {
            continue;
        };
        let settled = match c.result {
            Ok(out) => resolve.call(
                &JsValue::undefined(),
                &[JsValue::from(JsString::from(out.as_str()))],
                js,
            ),
            Err(e) => {
                let err = JsNativeError::error().with_message(e).to_opaque(js);
                reject.call(&JsValue::undefined(), &[err.into()], js)
            }
        };
        settled.map_err(|e| e.to_string())?;
        js.run_jobs();
    }

    let v = match promise.state() {
        PromiseState::Fulfilled(v) => v,
        PromiseState::Rejected(v) => return Err(display(&v, js)),
        PromiseState::Pending => {
            return Err(
                "script returned a Promise that cannot settle: no pending tool calls".into(),
            )
        }
    };
    let unhandled = STATE.with_borrow(|s| {
        (0..s.calls.len())
            .find(|&i| s.rejected[i] && !s.handled[i])
            .map(|i| s.promises[i].clone())
    });
    if let Some(p) = unhandled {
        let reason = match JsPromise::from_object(p).map(|p| p.state()) {
            Ok(PromiseState::Rejected(r)) => display(&r, js),
            _ => String::new(),
        };
        return Err(format!("unhandled Promise rejection: {reason}"));
    }
    Ok(export(&v, js))
}

fn pending() -> usize {
    STATE.with_borrow(|s| s.resolvers.iter().filter(|r| r.is_some()).count())
}

/// Go `promise.Result().String()`.
fn display(v: &JsValue, js: &mut JsContext) -> String {
    v.to_string(js)
        .map(|s| s.to_std_string_escaped())
        .unwrap_or_else(|e| e.to_string())
}

/// Go `fmt.Sprintf("%v", v.Export())`; `undefined`/`null` export to "".
fn export(v: &JsValue, js: &mut JsContext) -> String {
    if v.is_undefined() || v.is_null() {
        return String::new();
    }
    match v.to_json(js) {
        Ok(j) => go_value(&j),
        Err(_) => display(v, js),
    }
}

/// Exposes every tool (and its PascalCase alias) as an async function.
fn install_tools(js: &mut JsContext, names: &[String]) -> JsResult<()> {
    js.register_global_callable(
        js_string!("__codemode_call"),
        5,
        NativeFunction::from_fn_ptr(call_tool),
    )?;
    js.register_global_callable(
        js_string!("__codemode_handled"),
        1,
        NativeFunction::from_fn_ptr(mark_handled),
    )?;
    js.eval(Source::from_bytes(PRELUDE))?;
    let mut defs = String::new();
    for (i, name) in names.iter().enumerate() {
        let alias = super::functions::type_name(name);
        let aliases =
            std::iter::once(name.as_str()).chain((&alias != name).then_some(alias.as_str()));
        for n in aliases {
            defs.push_str(&format!(
                "globalThis[{}] = __codemode_tool({i});\n",
                Value::String(n.into())
            ));
        }
    }
    js.eval(Source::from_bytes(defs.as_bytes()))?;
    Ok(())
}

/// `__codemode_handled(promise)`: a handler was attached to a tool call.
fn mark_handled(_: &JsValue, args: &[JsValue], _: &mut JsContext) -> JsResult<JsValue> {
    if let Some(p) = args.first().and_then(JsValue::as_object) {
        STATE.with_borrow_mut(|s| {
            if let Some(i) = s.promises.iter().position(|q| JsObject::equals(q, p)) {
                s.handled[i] = true;
            }
        });
    }
    Ok(JsValue::undefined())
}

/// Go `toolEventLoop.callTool`: `__codemode_call(index, args, resolve,
/// reject, promise)` records the call and hands it to the async side.
fn call_tool(_: &JsValue, args: &[JsValue], js: &mut JsContext) -> JsResult<JsValue> {
    let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
    let tool = arg(0).to_u32(js)? as usize;
    let input = match arg(1) {
        a if a.is_object() => match a.to_json(js)? {
            Value::Object(m) => m,
            _ => Map::new(),
        },
        _ => Map::new(),
    };
    let func = |v: JsValue| {
        v.as_object()
            .cloned()
            .and_then(JsFunction::from_object)
            .ok_or_else(|| JsNativeError::typ().with_message("resolver is not a function"))
    };
    let (resolve, reject) = (func(arg(2))?, func(arg(3))?);
    let promise = arg(4)
        .as_object()
        .cloned()
        .ok_or_else(|| JsNativeError::typ().with_message("missing promise"))?;
    let sent = STATE.with_borrow_mut(|s| {
        let index = s.calls.len();
        s.calls.push(ToolCallInfo {
            name: s.tool_names[tool].clone(),
            arguments: Value::Object(input.clone()),
            ..Default::default()
        });
        s.resolvers.push(Some((resolve, reject)));
        s.promises.push(promise);
        s.handled.push(false);
        s.rejected.push(false);
        s.requests.as_ref().is_some_and(|r| {
            r.send(CallRequest {
                index,
                tool,
                args: input,
            })
            .is_ok()
        })
    });
    if !sent {
        return Err(JsError::from_native(
            JsNativeError::error().with_message("code mode is shutting down"),
        ));
    }
    Ok(JsValue::undefined())
}

/// Go `console`: `error` writes to stderr, everything else to stdout.
fn install_console(js: &mut JsContext) -> JsResult<()> {
    fn out(_: &JsValue, args: &[JsValue], js: &mut JsContext) -> JsResult<JsValue> {
        let line = println_args(args, js);
        STATE.with_borrow_mut(|s| s.stdout.push_str(&line));
        Ok(JsValue::undefined())
    }
    fn err(_: &JsValue, args: &[JsValue], js: &mut JsContext) -> JsResult<JsValue> {
        let line = println_args(args, js);
        STATE.with_borrow_mut(|s| s.stderr.push_str(&line));
        Ok(JsValue::undefined())
    }
    let mut init = ObjectInitializer::new(js);
    for name in ["debug", "info", "log", "trace", "warn"] {
        init.function(NativeFunction::from_fn_ptr(out), JsString::from(name), 0);
    }
    init.function(NativeFunction::from_fn_ptr(err), js_string!("error"), 0);
    let console = init.build();
    js.register_global_property(js_string!("console"), console, Attribute::all())
}

/// Go `fmt.Fprintln(w, args...)` over exported values: space-separated with
/// a trailing newline; `undefined`/`null` print as `<nil>`.
fn println_args(args: &[JsValue], js: &mut JsContext) -> String {
    let parts: Vec<String> = args
        .iter()
        .map(|a| match a.to_json(js) {
            Ok(Value::String(s)) => s,
            Ok(j) => go_value(&j),
            Err(_) => display(a, js),
        })
        .collect();
    format!("{}\n", parts.join(" "))
}

/// Go marshals `ScriptResult` with `json.Marshal`.
pub fn marshal(r: &ScriptResult) -> String {
    serde_json::to_string(r).unwrap_or_default()
}
