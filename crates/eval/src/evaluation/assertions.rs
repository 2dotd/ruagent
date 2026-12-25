//! Port of `pkg/evaluation/assertions.go`.

pub use super::session_ext::AssertionResult;
use super::session_ext::Assertion;

/// Evaluates all assertions against the response and auxiliary data.
pub(crate) fn run_assertions(
    assertions: &[Assertion],
    response: &str,
    cost: f64,
    tool_calls: &[String],
) -> Vec<AssertionResult> {
    assertions
        .iter()
        .map(|a| eval_assertion(a, response, cost, tool_calls))
        .collect()
}

fn eval_assertion(a: &Assertion, response: &str, cost: f64, tool_calls: &[String]) -> AssertionResult {
    let mut r = AssertionResult {
        name: a.name.clone(),
        kind: a.kind.clone(),
        ..Default::default()
    };
    let (passed, reason) = match a.kind.to_lowercase().as_str() {
        "contains" => (
            response.contains(&a.value),
            format!("response does not contain {:?}", a.value),
        ),
        "not_contains" => (
            !response.contains(&a.value),
            format!("response contains {:?}", a.value),
        ),
        "equals" => (
            response.trim() == a.value.trim(),
            "response does not equal expected value".to_string(),
        ),
        "starts_with" => (
            response.starts_with(&a.value),
            format!("response does not start with {:?}", a.value),
        ),
        "ends_with" => (
            response.trim().ends_with(&a.value),
            format!("response does not end with {:?}", a.value),
        ),
        "regex" => match regex::Regex::new(&a.value) {
            Err(e) => (false, format!("invalid regex {:?}: {e}", a.value)),
            Ok(re) => (
                re.is_match(response),
                format!("response does not match pattern {:?}", a.value),
            ),
        },
        "cost_threshold" => match a.value.parse::<f64>() {
            Err(e) => (false, format!("invalid cost threshold {:?}: {e}", a.value)),
            Ok(threshold) => (
                cost <= threshold,
                format!("cost ${cost:.6} exceeds threshold ${threshold:.6}"),
            ),
        },
        "tool_called" => (
            tool_calls.contains(&a.value),
            format!("tool {:?} was not called", a.value),
        ),
        _ => (false, format!("unknown assertion type {:?}", a.kind)),
    };
    r.passed = passed;
    if !passed {
        r.reason = reason;
    }
    r
}
