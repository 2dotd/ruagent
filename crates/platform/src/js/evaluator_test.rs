//! Tests ported from docker-agent `pkg/js/eval_test.go`.

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::tools::{ToolCall, ToolCallResult, ToolHandler, ToolRuntime};
use ruagent_core::{Context, Result};

use super::*;

struct PrefixHandler(&'static str);

#[async_trait]
impl ToolHandler for PrefixHandler {
    async fn call(
        &self,
        _ctx: &Context,
        call: &ToolCall,
        _runtime: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        Ok(ToolCallResult::success(format!(
            "{}{}",
            self.0, call.function.arguments
        )))
    }
}

fn tool(name: &str, prefix: &'static str) -> Tool {
    Tool {
        name: name.to_owned(),
        parameters: serde_json::json!({"type": "object"}),
        handler: Some(Arc::new(PrefixHandler(prefix))),
        ..Default::default()
    }
}

// Go TestEvaluate.
#[test]
fn evaluate() {
    let mock_tools = vec![tool("echo", "echoed: "), tool("shell", "output: ")];
    for (name, input, tools, expected) in [
        ("simple string literal", "${\"hello\"}", false, "hello"),
        ("simple number", "${42}", false, "42"),
        ("arithmetic", "${1 + 2}", false, "3"),
        (
            "tool call",
            "${echo({msg: \"test\"})}",
            true,
            "echoed: {\"msg\":\"test\"}",
        ),
        (
            "tool call with string concatenation",
            "${\"result: \" + echo({msg: \"test\"})}",
            true,
            "result: echoed: {\"msg\":\"test\"}",
        ),
        ("invalid syntax", "${{invalid}", false, "${{invalid}"),
        ("no expressions", "Just plain text", true, "Just plain text"),
        (
            "expression with arguments",
            "Status: ${shell({cmd: \"git status\"})}",
            true,
            "Status: output: {\"cmd\":\"git status\"}",
        ),
        (
            "multiple expressions",
            "${echo({val:1})}, ${echo({val:2})}",
            true,
            "echoed: {\"val\":1}, echoed: {\"val\":2}",
        ),
        (
            "expression with text around",
            "Before ${echo({msg:\"hi\"})} after",
            true,
            "Before echoed: {\"msg\":\"hi\"} after",
        ),
        (
            "unclosed brace is ignored",
            "Unclosed ${foo",
            false,
            "Unclosed ${foo",
        ),
        (
            "mixed known and unknown expressions",
            "Known: ${echo({msg: \"hi\"})}, Unknown: ${undefined_tool()}",
            true,
            "Known: echoed: {\"msg\":\"hi\"}, Unknown: ${undefined_tool()}",
        ),
        (
            "unknown expression preserves shell calls",
            "Lint: ${shell({cmd: \"task lint\"})}\n${unknown_tool()}",
            true,
            "Lint: output: {\"cmd\":\"task lint\"}\n${unknown_tool()}",
        ),
        (
            "nested braces in tool args",
            "${shell({cmd: \"echo }\"})}",
            true,
            "output: {\"cmd\":\"echo }\"}",
        ),
    ] {
        let evaluator = Evaluator::new(if tools {
            mock_tools.clone()
        } else {
            Vec::new()
        });
        assert_eq!(
            evaluator.evaluate(&Context::background(), input, &[]),
            expected,
            "{name}"
        );
    }
}

#[test]
fn arguments_are_available_as_array() {
    let evaluator = Evaluator::new(Vec::new());
    let args = vec!["hello".to_owned(), "world".to_owned()];
    assert_eq!(
        evaluator.evaluate(
            &Context::background(),
            "${args[0]} ${args.join(\"-\")} ${args.length}",
            &args,
        ),
        "hello hello-world 2"
    );
}

#[test]
fn optional_null_tool_arguments_are_omitted() {
    let mut echo = tool("echo", "echoed: ");
    echo.parameters = serde_json::json!({
        "type": "object",
        "required": ["kept"]
    });
    let evaluator = Evaluator::new(vec![echo]);
    assert_eq!(
        evaluator.evaluate(
            &Context::background(),
            "${echo({kept: null, omitted: null, value: 1})}",
            &[],
        ),
        "echoed: {\"kept\":null,\"value\":1}"
    );
}

#[test]
fn tool_binding_edges_match_goja_conversion() {
    let evaluator = Evaluator::new(vec![
        tool("echo", "echoed: "),
        tool("args", "wrong: "),
        tool("__ruagent_call_tool", "bridge: "),
    ]);
    let args = vec!["first".to_owned()];
    let ctx = Context::background();

    assert_eq!(evaluator.evaluate(&ctx, "${args[0]}", &args), "first");
    assert_eq!(
        evaluator.evaluate(&ctx, "${__ruagent_call_tool({z:1,a:2})}", &args),
        "bridge: {\"a\":2,\"z\":1}"
    );
    assert_eq!(
        evaluator.evaluate(&ctx, "${echo(['x'])}", &args),
        "echoed: {\"0\":\"x\"}"
    );
    assert_eq!(
        evaluator.evaluate(&ctx, "${echo(null)}", &args),
        "echoed: {}"
    );
    assert_eq!(evaluator.evaluate(&ctx, "${echo(1)}", &args), "${echo(1)}");

    let mut malformed = tool("bad", "bad: ");
    malformed.parameters = serde_json::json!({"required": "x"});
    let malformed = Evaluator::new(vec![malformed]);
    assert_eq!(
        malformed.evaluate(&ctx, "${bad({x:null})}", &[]),
        "${bad({x:null})}"
    );
}
