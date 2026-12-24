//! Port of `NewHandler`, `NewRuntimeHandler`, `UnmarshalToolArguments`,
//! `ResultJSON` from `pkg/tools/tools.go`.

use std::future::Future;
use std::marker::PhantomData;
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use ruagent_core::context::Context;
use ruagent_core::tools::{ToolCall, ToolCallResult, ToolHandler, ToolRuntime};
use ruagent_core::Result;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::aijson;

/// Go `UnmarshalToolArguments`: empty args are `{}`; shape repairs are driven
/// by `schema` (the tool's parameters) and logged as `tool_input_repaired`.
pub fn unmarshal_tool_arguments<T: DeserializeOwned>(
    call: &ToolCall,
    schema: &Value,
) -> serde_json::Result<T> {
    let args = if call.function.arguments.is_empty() {
        "{}"
    } else {
        call.function.arguments.as_str()
    };
    let mut log = |kinds: &[aijson::Kind]| {
        let repairs: Vec<&str> = kinds.iter().map(|k| k.as_str()).collect();
        tracing::info!(tool = %call.function.name, ?repairs, "tool_input_repaired");
    };
    aijson::unmarshal(args.as_bytes(), schema, Some(&mut log))
}

struct TypedHandler<T, F> {
    schema: Value,
    f: F,
    _t: PhantomData<fn() -> T>,
}

#[async_trait]
impl<T, F, Fut> ToolHandler for TypedHandler<T, F>
where
    T: DeserializeOwned + Send + 'static,
    F: Fn(Context, T) -> Fut + Send + Sync,
    Fut: Future<Output = Result<ToolCallResult>> + Send,
{
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        let params: T = unmarshal_tool_arguments(call, &self.schema)?;
        (self.f)(ctx.clone(), params).await
    }
}

/// Go `NewHandler[T]`. `schema` is the tool's parameters (repair prior).
pub fn new_handler<T, F, Fut>(schema: Value, f: F) -> Arc<dyn ToolHandler>
where
    T: DeserializeOwned + Send + 'static,
    F: Fn(Context, T) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<ToolCallResult>> + Send + 'static,
{
    Arc::new(TypedHandler {
        schema,
        f,
        _t: PhantomData,
    })
}

pub type RuntimeFn<T> = dyn for<'a> Fn(&'a Context, T, &'a dyn ToolRuntime) -> BoxFuture<'a, Result<ToolCallResult>>
    + Send
    + Sync;

struct TypedRuntimeHandler<T> {
    schema: Value,
    f: Box<RuntimeFn<T>>,
}

#[async_trait]
impl<T: DeserializeOwned + Send + 'static> ToolHandler for TypedRuntimeHandler<T> {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        let params: T = unmarshal_tool_arguments(call, &self.schema)?;
        (self.f)(ctx, params, rt).await
    }
}

/// Go `NewRuntimeHandler[T]`: the typed function also gets the runtime handle.
pub fn new_runtime_handler<T, F>(schema: Value, f: F) -> Arc<dyn ToolHandler>
where
    T: DeserializeOwned + Send + 'static,
    F: for<'a> Fn(&'a Context, T, &'a dyn ToolRuntime) -> BoxFuture<'a, Result<ToolCallResult>>
        + Send
        + Sync
        + 'static,
{
    Arc::new(TypedRuntimeHandler {
        schema,
        f: Box::new(f),
    })
}

/// Go `JSONResultOptions`.
#[derive(Debug, Clone, Copy, Default)]
pub struct JsonResultOptions {
    pub escape_html: bool,
}

/// Go `ResultJSON`: no HTML escaping (saves tokens).
pub fn result_json<T: Serialize + ?Sized>(v: &T) -> ToolCallResult {
    result_json_with_options(v, JsonResultOptions::default())
}

pub fn result_json_with_options<T: Serialize + ?Sized>(
    v: &T,
    opts: JsonResultOptions,
) -> ToolCallResult {
    match serde_json::to_string(v) {
        Ok(s) if opts.escape_html => {
            // <, >, & only occur inside JSON strings, so a textual replace is exact.
            ToolCallResult::success(
                s.replace('<', "\\u003c")
                    .replace('>', "\\u003e")
                    .replace('&', "\\u0026"),
            )
        }
        Ok(s) => ToolCallResult::success(s),
        Err(e) => ToolCallResult::error(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::tools::NoopRuntime;
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Deserialize)]
    struct Args {
        paths: Vec<String>,
    }

    fn schema() -> Value {
        json!({"type":"object","properties":{"paths":{"type":"array","items":{"type":"string"}}}})
    }

    #[tokio::test]
    async fn new_handler_decodes_and_repairs() {
        let h = new_handler(schema(), |_ctx, a: Args| async move {
            Ok(ToolCallResult::success(a.paths.join(",")))
        });
        let call = ToolCall::function("1", "t", r#"{"paths":"a.txt"}"#);
        let r = h
            .call(&Context::background(), &call, &NoopRuntime)
            .await
            .unwrap();
        assert_eq!(r.output, "a.txt");
    }

    #[tokio::test]
    async fn new_handler_bad_args_is_error_not_result() {
        let h = new_handler(schema(), |_ctx, _a: Args| async move {
            Ok(ToolCallResult::success("x"))
        });
        let call = ToolCall::function("1", "t", "{bad");
        assert!(h
            .call(&Context::background(), &call, &NoopRuntime)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn empty_arguments_are_empty_object() {
        #[derive(Deserialize)]
        struct Empty {}
        let h = new_handler(Value::Null, |_ctx, _a: Empty| async move {
            Ok(ToolCallResult::success("ok"))
        });
        let r = h
            .call(
                &Context::background(),
                &ToolCall::function("1", "t", ""),
                &NoopRuntime,
            )
            .await
            .unwrap();
        assert_eq!(r.output, "ok");
    }

    #[tokio::test]
    async fn runtime_handler_sees_runtime() {
        let h = new_runtime_handler(schema(), |ctx, a: Args, rt| {
            Box::pin(async move {
                let recall = rt.recall(ctx, "x").await;
                Ok(ToolCallResult::success(format!(
                    "{} {}",
                    a.paths.len(),
                    recall.is_err()
                )))
            })
        });
        let r = h
            .call(
                &Context::background(),
                &ToolCall::function("1", "t", r#"{"paths":[]}"#),
                &NoopRuntime,
            )
            .await
            .unwrap();
        assert_eq!(r.output, "0 true");
    }

    #[test]
    fn result_json_no_html_escape() {
        let r = result_json(&json!({"a":"<b>&"}));
        assert_eq!(r.output, r#"{"a":"<b>&"}"#);
        assert!(!r.is_error);
        let r = result_json_with_options(
            &json!({"a":"<b>&"}),
            JsonResultOptions { escape_html: true },
        );
        assert_eq!(r.output, "{\"a\":\"\\u003cb\\u003e\\u0026\"}");
    }

    #[test]
    fn result_json_error_on_unserializable() {
        let mut m = std::collections::HashMap::new();
        m.insert(vec![1u8], 1);
        let r = result_json(&m);
        assert!(r.is_error);
    }
}
