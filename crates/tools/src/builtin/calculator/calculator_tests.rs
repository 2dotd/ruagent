//! Port of `pkg/tools/builtin/calculator/calculator_test.go`.

use std::cmp::Ordering;
use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_core::tools::{NoopRuntime, ToolCall, ToolSet};

use super::evaluate::{check_size, evaluate, EvalError, MAX_DEPTH, MAX_EXPRESSION_BYTES};
use super::*;

/// Go `TestCalculate`. The `decimal` column defaults to `result` when empty.
#[tokio::test]
async fn test_calculate() {
    let tests: &[(&str, &str, Option<&str>, bool)] = &[
        ("2 + 3 * 4", "14", None, false),
        ("(2 + 3) * 4", "20", None, false),
        ("  \n -12 + +2 \t", "-10", None, false),
        ("0.1 + 0.2", "0.3", None, false),
        ("(19.99 * 3) * (1 + 8.25 / 100)", "64.917525", None, false),
        ("9007199254740993 + 1", "9007199254740994", None, false),
        (
            "9223372036854775807 * 2",
            "18446744073709551614",
            None,
            false,
        ),
        ("1 / 8", "0.125", None, false),
        ("1 / 3", "1/3", Some("0.33333333333333333333"), true),
        ("2 / 3", "2/3", Some("0.66666666666666666667"), true),
        ("-1 / 6", "-1/6", Some("-0.16666666666666666667"), true),
        ("1 / 3 * 3", "1", None, false),
        ("1 / 3 + 1 / 6", "0.5", None, false),
        ("1e3 + 2.5E-2", "1000.025", None, false),
        ("1e+2", "100", None, false),
        (".5 + 1.", "1.5", None, false),
        ("010 + 008", "18", None, false),
        ("00009", "9", None, false),
        ("0000", "0", None, false),
        ("010 / 008", "1.25", None, false),
        ("010e0 + 008.0", "18", None, false),
        ("-0", "0", None, false),
        ("10 / 4 / 2", "1.25", None, false),
        ("10 - 4 - 2", "4", None, false),
        ("17 % 5", "2", None, false),
        ("-17 % 5", "-2", None, false),
        ("17 % -5", "2", None, false),
        ("2^10", "1024", None, false),
        ("2^-3", "0.125", None, false),
        ("(1 / 3)^-2", "9", None, false),
        ("2^3^2", "512", None, false),
        ("-2^2", "-4", None, false),
        ("(-2)^2", "4", None, false),
        ("2^0", "1", None, false),
        ("0^2", "0", None, false),
        ("(-2)^3", "-8", None, false),
    ];

    for (expression, result, decimal, approximate) in tests {
        let out = calculate(
            &Context::background(),
            Args {
                expression: expression.to_string(),
            },
        );
        assert!(!out.is_error, "{expression}: {}", out.output);
        let got: CalcResult =
            serde_json::from_str(&out.output).unwrap_or_else(|e| panic!("{expression}: {e}"));
        assert_eq!(
            got,
            CalcResult {
                result: result.to_string(),
                decimal: decimal.unwrap_or(result).to_string(),
                approximate: *approximate,
            },
            "{expression}"
        );
    }
}

/// Go `TestCalculateErrors`.
#[tokio::test]
async fn test_calculate_errors() {
    let tests: Vec<(&str, String, &str)> = vec![
        ("empty", String::new(), "expected a number"),
        ("whitespace", " \n\t".into(), "expected a number"),
        ("missing operand", "1 +".into(), "expected a number"),
        ("unclosed group", "(1 + 2".into(), "expected ')'"),
        ("extra group", "1 + 2)".into(), "unexpected character"),
        ("empty group", "()".into(), "expected a number"),
        ("dot", ".".into(), "expected a number"),
        ("two decimals", "1.2.3".into(), "unexpected character"),
        ("comma", "1,000".into(), "unexpected character"),
        (
            "implicit multiplication",
            "2(3)".into(),
            "unexpected character",
        ),
        ("division by zero", "1 / (2 - 2)".into(), "division by zero"),
        ("remainder by zero", "1 % 0".into(), "remainder by zero"),
        ("fractional remainder", "1.5 % 1".into(), "integer operands"),
        ("fractional divisor", "1 % .5".into(), "integer operands"),
        (
            "fractional power",
            "4^0.5".into(),
            "exponent must be an integer",
        ),
        ("zero to zero", "0^0".into(), "zero or negative power"),
        ("zero to negative", "0^-1".into(), "zero or negative power"),
        (
            "large exponent",
            "2^1025".into(),
            "exponent must be an integer",
        ),
        (
            "large negative exponent",
            "2^-1025".into(),
            "exponent must be an integer",
        ),
        (
            "overflowing exponent",
            "2^99999999999999999999".into(),
            "exponent must be an integer",
        ),
        (
            "large scientific exponent",
            "1e1025".into(),
            "scientific exponent",
        ),
        (
            "small scientific exponent",
            "1e-1025".into(),
            "scientific exponent",
        ),
        (
            "overflowing scientific exponent",
            "1e99999999999999999999".into(),
            "scientific exponent",
        ),
        (
            "missing scientific exponent",
            "1e".into(),
            "scientific exponent",
        ),
        (
            "missing signed exponent",
            "1e-".into(),
            "scientific exponent",
        ),
        ("hexadecimal", "0xff".into(), "unexpected character"),
        ("variable", "x + 2".into(), "expected a number"),
        ("function", "sqrt(4)".into(), "expected a number"),
        ("code", "1; alert(1)".into(), "unexpected character"),
        ("NaN", "NaN".into(), "expected a number"),
        ("infinity", "Inf".into(), "expected a number"),
        (
            "length limit",
            "1".repeat(MAX_EXPRESSION_BYTES + 1),
            "exceeds 8192 bytes",
        ),
        (
            "nesting limit",
            format!(
                "{}1{}",
                "(".repeat(MAX_DEPTH + 1),
                ")".repeat(MAX_DEPTH + 1)
            ),
            "nesting exceeds",
        ),
        (
            "unary limit",
            format!("-{}1", "-".repeat(MAX_DEPTH + 1)),
            "nesting exceeds",
        ),
        (
            "power nesting limit",
            format!("{}1", "1^".repeat(MAX_DEPTH + 1)),
            "nesting exceeds",
        ),
        ("power size limit", "(10^1000)^1000".into(), "power exceeds"),
        (
            "value size limit",
            "10^1000 * 10^1000 * 10^1000 * 10^1000 * 10^1000".into(),
            "value exceeds",
        ),
    ];

    for (name, expression, want) in &tests {
        let out = calculate(
            &Context::background(),
            Args {
                expression: expression.clone(),
            },
        );
        assert!(out.is_error, "{name}: expected an error result");
        assert!(
            out.output.contains(want),
            "{name}: {} must contain {want:?}",
            out.output
        );
    }
}

/// Go `TestCalculateCanceled` (`ErrorIs(err, context.Canceled)`).
#[tokio::test]
async fn test_calculate_canceled() {
    let ctx = Context::background();
    ctx.cancel.cancel();
    let err = evaluate(&ctx, "1 + 2").expect_err("cancelled context");
    assert!(matches!(err, EvalError::Cancelled), "{err}");
}

/// Go `TestCalculatorTool`: tool shape, instructions, schemas and the three
/// handler invocations.
#[tokio::test]
async fn test_calculator_tool() {
    let ts: Arc<dyn ToolSet> = CalculatorToolSet::create().expect("creates");
    let list = ts.tools(&Context::background()).await.expect("tools");
    assert_eq!(list.len(), 1);
    let tool = &list[0];
    assert_eq!(tool.name, TOOL_NAME_CALCULATE);
    assert_eq!(tool.category, "calculator");
    assert_eq!(tool.annotations.read_only_hint, Some(true));
    assert_eq!(tool.annotations.idempotent_hint, Some(true));
    assert!(!crate::graph::as_::<dyn Instructable>(&ts)
        .expect("Instructable")
        .instructions()
        .is_empty());
    assert_eq!(tool.parameters, args_schema());
    assert_eq!(tool.output_schema, result_schema());

    let cases: [(String, bool); 3] = [
        (r#"{"expression":"0.1 + 0.2"}"#.into(), false),
        (r#"{"expression":"1 / 0"}"#.into(), true),
        ("{}".into(), true),
    ];
    for (args, want_error) in cases {
        let call = ToolCall::function("1", TOOL_NAME_CALCULATE, args.clone());
        let result = tool
            .handler
            .as_ref()
            .expect("handler")
            .call(&Context::background(), &call, &NoopRuntime)
            .await
            .expect("handler call");
        if want_error {
            assert!(result.is_error, "{args}: {}", result.output);
        } else {
            assert!(!result.is_error, "{args}");
            // Go `assert.JSONEq`.
            let got: serde_json::Value =
                serde_json::from_str(&result.output).expect("output is JSON");
            let want: serde_json::Value =
                serde_json::from_str(r#"{"result":"0.3","decimal":"0.3","approximate":false}"#)
                    .expect("literal is JSON");
            assert_eq!(got, want, "{args}");
        }
    }
}

/// Go `FuzzEvaluate`: the fuzz harness itself needs cargo-fuzz, which this
/// port does not carry; the seed corpus runs as a plain test with the same
/// invariant — a successful `evaluate` stays within the size limits.
#[tokio::test]
async fn fuzz_evaluate_seeds() {
    for expression in [
        "0.1 + 0.2",
        "1/3",
        "2^-3^2",
        "0^0",
        "1e99999",
        "()",
        "1; alert(1)",
    ] {
        match evaluate(&Context::background(), expression) {
            Ok(value) => check_size(&value).expect("evaluate result within size limits"),
            Err(e) => assert!(
                !matches!(e, EvalError::Cancelled),
                "{expression}: background context must not cancel"
            ),
        }
    }
}

/// Go `TestExactResultsCanBeReused`: the exact `result` string feeds back
/// into the parser unchanged.
#[tokio::test]
async fn test_exact_results_can_be_reused() {
    for expression in ["(2^-1023)^4", "1 / (2^1000 - 1)", "10^1000"] {
        let out = calculate(
            &Context::background(),
            Args {
                expression: expression.to_string(),
            },
        );
        assert!(!out.is_error, "{expression}: {}", out.output);
        let got: CalcResult =
            serde_json::from_str(&out.output).unwrap_or_else(|e| panic!("{expression}: {e}"));
        let reused = evaluate(&Context::background(), &format!("({}) * 1", got.result))
            .unwrap_or_else(|e| panic!("{expression}: re-parse: {e}"));
        let original = evaluate(&Context::background(), expression).expect("evaluate original");
        assert_eq!(
            original.cmp(&reused),
            Ordering::Equal,
            "{expression}: {} vs {}",
            original.rat_string(),
            reused.rat_string()
        );
    }
}
