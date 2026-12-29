//! Port of `pkg/tools/builtin/think/think_test.go`, 1:1.

use std::any::Any;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_core::schema::schema_to_map;
use ruagent_core::tools::{NoopRuntime, ScratchpadAppender, ToolCall, ToolHandler};

use super::*;

/// Go `scratchpadRuntime`.
#[derive(Default)]
struct ScratchpadRuntime {
    thoughts: Mutex<Vec<String>>,
}

#[async_trait]
impl ScratchpadAppender for ScratchpadRuntime {
    async fn append_thought(
        &self,
        ctx: &Context,
        _owner: &(dyn Any + Send + Sync),
        thought: &str,
    ) -> Result<Vec<String>> {
        let mut thoughts = self.thoughts.lock().unwrap();
        if ctx.is_cancelled() {
            return Err(ruagent_core::Error::Cancelled);
        }
        thoughts.push(thought.to_string());
        Ok(thoughts.clone())
    }
}

#[async_trait]
impl ToolRuntime for ScratchpadRuntime {
    fn scratchpad(&self) -> Option<&dyn ScratchpadAppender> {
        Some(self)
    }
    fn scratchpad_scoped(&self) -> bool {
        true
    }
}

/// Go `scopedWithoutScratchpad`.
struct ScopedWithoutScratchpad;

#[async_trait]
impl ToolRuntime for ScopedWithoutScratchpad {
    fn scratchpad_scoped(&self) -> bool {
        true
    }
}

/// Go `thinkHandler`.
async fn think_handler() -> Arc<dyn ToolHandler> {
    let all_tools = ThinkToolSet::new()
        .tools(&Context::background())
        .await
        .unwrap();
    assert_eq!(all_tools.len(), 1);
    all_tools.into_iter().next().unwrap().handler.unwrap()
}

/// Go `callThink`: a tool-level error becomes `Err(output)`.
async fn call_think(
    ctx: &Context,
    handler: &dyn ToolHandler,
    thought: &str,
    rt: &dyn ToolRuntime,
) -> std::result::Result<String, String> {
    let args = format!(
        r#"{{"thought":{}}}"#,
        serde_json::Value::String(thought.into())
    );
    let call = ToolCall::function("1", TOOL_NAME_THINK, args);
    let result = handler
        .call(ctx, &call, rt)
        .await
        .map_err(|e| e.to_string())?;
    if result.is_error {
        return Err(result.output);
    }
    Ok(result.output)
}

/// Go `TestThinkTool_Handler`.
#[tokio::test]
async fn think_tool_handler() {
    let handler = think_handler().await;
    let rt = ScratchpadRuntime::default();
    let ctx = Context::background();
    let output = call_think(&ctx, handler.as_ref(), "This is a test thought", &rt).await;
    assert_eq!(output.unwrap(), "Thoughts:\nThis is a test thought");
    let output = call_think(&ctx, handler.as_ref(), "Another thought", &rt).await;
    assert_eq!(
        output.unwrap(),
        "Thoughts:\nThis is a test thought\nAnother thought"
    );
}

/// Go `TestThinkTool_SequentialOutput`.
#[tokio::test]
async fn think_tool_sequential_output() {
    let handler = think_handler().await;
    let rt = ScratchpadRuntime::default();
    let ctx = Context::background();
    let output = call_think(&ctx, handler.as_ref(), "first", &rt).await;
    assert_eq!(output.unwrap(), "Thoughts:\nfirst");
    let output = call_think(&ctx, handler.as_ref(), "second", &rt).await;
    assert_eq!(output.unwrap(), "Thoughts:\nfirst\nsecond");
}

/// Go `TestThinkTool_ConcurrentCalls`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn think_tool_concurrent_calls() {
    const N: usize = 64;
    let handler = think_handler().await;
    let rt = Arc::new(ScratchpadRuntime::default());
    let thoughts: Vec<String> = (0..N).map(|i| format!("thought-{i:02}")).collect();

    let mut tasks = Vec::with_capacity(N);
    for thought in &thoughts {
        let (handler, rt, thought) = (Arc::clone(&handler), Arc::clone(&rt), thought.clone());
        tasks.push(tokio::spawn(async move {
            call_think(
                &Context::background(),
                handler.as_ref(),
                &thought,
                rt.as_ref(),
            )
            .await
        }));
    }
    for (task, thought) in tasks.into_iter().zip(&thoughts) {
        let output = task.await.unwrap().unwrap();
        let lines: Vec<&str> = output.split('\n').collect();
        assert_eq!(lines[0], "Thoughts:");
        assert!(lines[1..].contains(&thought.as_str()), "{output}");
    }

    let output = call_think(
        &Context::background(),
        handler.as_ref(),
        "final",
        rt.as_ref(),
    )
    .await
    .unwrap();
    let lines: Vec<&str> = output.split('\n').collect();
    assert_eq!(lines.len(), N + 2);
    assert_eq!(lines[0], "Thoughts:");
    let mut got: Vec<&str> = lines[1..=N].to_vec();
    got.sort_unstable();
    let mut want: Vec<&str> = thoughts.iter().map(String::as_str).collect();
    want.sort_unstable();
    assert_eq!(got, want);
    assert_eq!(lines[N + 1], "final");
}

/// Go `TestThinkTool_OutputSchema`.
#[tokio::test]
async fn think_tool_output_schema() {
    let all_tools = ThinkToolSet::new()
        .tools(&Context::background())
        .await
        .unwrap();
    assert!(!all_tools.is_empty());
    for tool in all_tools {
        assert!(!tool.output_schema.is_null());
    }
}

/// Go `TestThinkTool_ParametersAreObjects`.
#[tokio::test]
async fn think_tool_parameters_are_objects() {
    let all_tools = ThinkToolSet::new()
        .tools(&Context::background())
        .await
        .unwrap();
    assert!(!all_tools.is_empty());
    for tool in all_tools {
        let m = schema_to_map(&tool.parameters).unwrap();
        assert_eq!(
            m.get("type").and_then(serde_json::Value::as_str),
            Some("object")
        );
    }
}

/// Go `TestThinkTool_UnscopedIsEphemeral`.
#[tokio::test]
async fn think_tool_unscoped_is_ephemeral() {
    let handler = think_handler().await;
    for thought in ["first\nline", "second", ""] {
        let output = call_think(
            &Context::background(),
            handler.as_ref(),
            thought,
            &NoopRuntime,
        )
        .await
        .unwrap();
        assert_eq!(output, format!("Thoughts:\n{thought}"));
    }
}

/// Go `TestThinkTool_Failures`. Rust's cancellation error reads "cancelled".
#[tokio::test]
async fn think_tool_failures() {
    let handler = think_handler().await;
    let err = call_think(
        &Context::background(),
        handler.as_ref(),
        "hidden",
        &ScopedWithoutScratchpad,
    )
    .await
    .unwrap_err();
    assert!(err.contains("unavailable"), "{err}");

    let ctx = Context::background().child();
    ctx.cancel.cancel();
    let rt = ScratchpadRuntime::default();
    let err = call_think(&ctx, handler.as_ref(), "cancelled", &rt)
        .await
        .unwrap_err();
    assert!(err.contains("cancelled"), "{err}");
    assert!(rt.thoughts.lock().unwrap().is_empty());
}
