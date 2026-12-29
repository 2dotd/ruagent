//! Go `pkg/js` command evaluator: expands `${...}` JavaScript expressions
//! with `args` and the current agent's tools bound in a fresh Boa context.

use std::cell::RefCell;
use std::collections::HashMap;

use boa_engine::{
    js_string, property::Attribute, Context as JsContext, JsNativeError, JsResult, JsValue,
    NativeFunction, Source,
};
use ruagent_core::tools::{NoopRuntime, Tool, ToolCall};
use ruagent_core::Context;

#[derive(Clone)]
struct Bindings {
    ctx: Context,
    tools: HashMap<String, Tool>,
}

thread_local! {
    // Boa native callbacks cannot capture Rust `Tool` values because Boa's
    // captures must implement its GC `Trace`. Evaluation is synchronous, so
    // a thread-local stack supplies the active bindings without unsafe code.
    static BINDINGS: RefCell<Vec<Bindings>> = const { RefCell::new(Vec::new()) };
}

struct BindingGuard;

impl BindingGuard {
    fn push(bindings: Bindings) -> Self {
        BINDINGS.with(|slot| slot.borrow_mut().push(bindings));
        Self
    }
}

impl Drop for BindingGuard {
    fn drop(&mut self) {
        BINDINGS.with(|slot| {
            slot.borrow_mut().pop();
        });
    }
}

/// Go `js.Expander` as built by `js.NewEvaluator`.
#[derive(Clone, Default)]
pub struct Evaluator {
    tools: Vec<Tool>,
}

impl Evaluator {
    /// Go `NewEvaluator`.
    pub fn new(tools: Vec<Tool>) -> Self {
        Self { tools }
    }

    /// Go `(*Expander).Evaluate`.
    pub fn evaluate(&self, ctx: &Context, input: &str, args: &[String]) -> String {
        if !input.contains("${") {
            return input.to_owned();
        }

        let bridge = {
            let mut name = "__ruagent_call_tool".to_owned();
            while self.tools.iter().any(|tool| tool.name == name) || name == "args" {
                name.push('_');
            }
            name
        };
        let tools = self
            .tools
            .iter()
            .cloned()
            .map(|tool| (tool.name.clone(), tool))
            .collect::<HashMap<_, _>>();
        let _guard = BindingGuard::push(Bindings {
            ctx: ctx.clone(),
            tools,
        });

        let mut js = JsContext::default();
        if js
            .register_global_builtin_callable(
                js_string!(bridge.as_str()),
                2,
                NativeFunction::from_fn_ptr(call_tool),
            )
            .is_err()
        {
            return input.to_owned();
        }

        let Ok(bridge_name) = serde_json::to_string(&bridge) else {
            return input.to_owned();
        };
        for tool in &self.tools {
            let Ok(name) = serde_json::to_string(&tool.name) else {
                continue;
            };
            let script = format!(
                "globalThis[{name}] = function(args) {{ return globalThis[{bridge_name}]({name}, args); }};"
            );
            if js.eval(Source::from_bytes(script.as_bytes())).is_err() {
                return input.to_owned();
            }
        }

        // Go binds tools first, then `args`, so a tool named `args` cannot
        // shadow the command argument array.
        let args = serde_json::to_value(args).unwrap_or_else(|_| serde_json::json!([]));
        let Ok(args) = JsValue::from_json(&args, &mut js) else {
            return input.to_owned();
        };
        if js
            .register_global_property(js_string!("args"), args, Attribute::all())
            .is_err()
        {
            return input.to_owned();
        }

        run_expansion(&mut js, input)
    }
}

fn call_tool(_this: &JsValue, args: &[JsValue], js: &mut JsContext) -> JsResult<JsValue> {
    let name = args
        .first()
        .and_then(JsValue::as_string)
        .map(|s| s.to_std_string_escaped())
        .ok_or_else(|| JsNativeError::typ().with_message("tool name must be a string"))?;
    let mut arguments = tool_arguments(args.get(1), js)?;

    let (ctx, tool) = BINDINGS
        .with(|slot| {
            let slot = slot.borrow();
            let active = slot.last()?;
            Some((active.ctx.clone(), active.tools.get(&name)?.clone()))
        })
        .ok_or_else(|| JsNativeError::error().with_message(format!("unknown tool '{name}'")))?;

    filter_optional_nulls(&tool, &mut arguments)?;
    sort_json_keys(&mut arguments);
    let encoded = serde_json::to_string(&arguments)
        .map_err(|e| JsNativeError::error().with_message(e.to_string()))?;
    let Some(handler) = tool.handler.clone() else {
        return Err(JsNativeError::error()
            .with_message(format!("tool '{}' has no handler", tool.name))
            .into());
    };
    let call = ToolCall::function(format!("jseval_{}", tool.name), &tool.name, encoded);

    // `ToolHandler` is async in Rust while Go's handler is synchronous. Run
    // it on a short-lived runtime on another thread so evaluation also works
    // when called from inside an existing Tokio runtime.
    let output = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        runtime
            .block_on(handler.call(&ctx, &call, &NoopRuntime))
            .map(|result| result.output)
            .map_err(|e| e.to_string())
    })
    .join()
    .map_err(|_| JsNativeError::error().with_message("tool handler panicked"))?
    .map_err(|e| JsNativeError::error().with_message(e))?;

    Ok(js_string!(output).into())
}

fn tool_arguments(value: Option<&JsValue>, js: &mut JsContext) -> JsResult<serde_json::Value> {
    let Some(value) = value else {
        return Ok(serde_json::json!({}));
    };
    if value.is_null_or_undefined() {
        return Ok(serde_json::json!({}));
    }
    match value.to_json(js)? {
        serde_json::Value::Object(object) => Ok(serde_json::Value::Object(object)),
        serde_json::Value::Array(values) => Ok(serde_json::Value::Object(
            values
                .into_iter()
                .enumerate()
                .map(|(index, value)| (index.to_string(), value))
                .collect(),
        )),
        _ => Err(JsNativeError::typ()
            .with_message("tool arguments must convert to an object")
            .into()),
    }
}

fn filter_optional_nulls(tool: &Tool, arguments: &mut serde_json::Value) -> JsResult<()> {
    let required = match tool.parameters.get("required") {
        None => Vec::new(),
        Some(serde_json::Value::Array(values)) => values
            .iter()
            .map(|value| {
                value.as_str().ok_or_else(|| {
                    JsNativeError::typ()
                        .with_message("tool schema required entries must be strings")
                })
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => {
            return Err(JsNativeError::typ()
                .with_message("tool schema required must be an array")
                .into());
        }
    };
    let Some(object) = arguments.as_object_mut() else {
        return Ok(());
    };
    object.retain(|name, value| !value.is_null() || required.contains(&name.as_str()));
    Ok(())
}

fn sort_json_keys(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(object) => {
            let old = std::mem::take(object);
            let mut entries = old.into_iter().collect::<Vec<_>>();
            entries.sort_by(|left, right| left.0.cmp(&right.0));
            for (name, mut value) in entries {
                sort_json_keys(&mut value);
                object.insert(name, value);
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                sort_json_keys(value);
            }
        }
        _ => {}
    }
}

fn run_expansion(js: &mut JsContext, text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('`', "\\`");
    let script = format!("`{escaped}`");
    match js.eval(Source::from_bytes(script.as_bytes())) {
        Ok(value) => value_to_string(&value, js).unwrap_or_default(),
        Err(_) => expand_expressions(js, text),
    }
}

fn expand_expressions(js: &mut JsContext, text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut offset = 0;
    while let Some(relative) = text[offset..].find("${") {
        let start = offset + relative;
        output.push_str(&text[offset..start]);
        let Some(end) = find_closing_brace(text, start + 2) else {
            output.push_str(&text[start..]);
            return output;
        };
        let full = &text[start..=end];
        let expression = &text[start + 2..end];
        match js.eval(Source::from_bytes(expression.as_bytes())) {
            Ok(value) if !value.is_null() && !value.is_undefined() => {
                output.push_str(&value_to_string(&value, js).unwrap_or_default());
            }
            Ok(_) => {}
            Err(_) => output.push_str(full),
        }
        offset = end + 1;
    }
    output.push_str(&text[offset..]);
    output
}

fn value_to_string(value: &JsValue, js: &mut JsContext) -> Option<String> {
    value
        .to_string(js)
        .ok()
        .map(|value| value.to_std_string_escaped())
}

fn find_closing_brace(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 1usize;
    let mut quote = None;
    let mut index = start;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(active) = quote {
            if byte == b'\\' && index + 1 < bytes.len() {
                index += 2;
                continue;
            }
            if byte == active {
                quote = None;
            }
            index += 1;
            continue;
        }
        match byte {
            b'\'' | b'"' | b'`' => quote = Some(byte),
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

#[cfg(test)]
#[path = "evaluator_test.rs"]
mod tests;
