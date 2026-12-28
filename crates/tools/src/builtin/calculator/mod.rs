//! Port of `pkg/tools/builtin/calculator`: exact rational arithmetic
//! behind a single tool, with no floating point and no code execution.
//! Tool-name constants are frozen API.

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolSet};
use ruagent_core::Result;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::capabilities::Instructable;
use crate::handler::{new_handler, result_json};

mod evaluate;

/// Go `ToolNameCalculate`.
pub const TOOL_NAME_CALCULATE: &str = "calculate";

/// Go `category`.
const CATEGORY: &str = "calculator";

/// Go `Args`. Go's JSON decode leaves a missing field at its zero value
/// (`{}` reaches `calculate` with an empty expression, which `evaluate`
/// rejects), so the field carries `#[serde(default)]` to match.
#[derive(Deserialize)]
pub struct Args {
    #[serde(default)]
    pub expression: String,
}

/// Go `Result`. Named `CalcResult` because bare `Result` would shadow
/// `ruagent_core::Result`.
#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq)]
pub struct CalcResult {
    pub result: String,
    pub decimal: String,
    pub approximate: bool,
}

/// Go `MustSchemaFor[Args]()`; key order matches the Go ground truth.
pub fn args_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "expression": {
                "description": "Arithmetic expression using decimal numbers (including scientific notation), parentheses, +, -, *, /, %, and ^ for integer powers. Example: (19.99 * 3) * (1 + 8.25 / 100). No variables or function calls. Maximum 8192 bytes.",
                "type": "string"
            }
        },
        "required": ["expression"],
        "type": "object"
    })
}

/// Go `MustSchemaFor[Result]()`; key order matches the Go ground truth.
pub fn result_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "approximate": {
                "description": "True only when the decimal field is rounded; result is always exact",
                "type": "boolean"
            },
            "decimal": {
                "description": "Decimal answer; non-terminating decimals are rounded to 20 decimal places",
                "type": "string"
            },
            "result": {
                "description": "Exact answer as a decimal or, for non-terminating decimals, a reduced fraction",
                "type": "string"
            }
        },
        "required": ["approximate", "decimal", "result"],
        "type": "object"
    })
}

pub struct CalculatorToolSet;

impl CalculatorToolSet {
    /// Go `New`.
    pub fn new() -> Arc<Self> {
        Arc::new(Self)
    }

    /// Go `CreateToolSet` (used by the tools registry).
    pub fn create() -> Result<Arc<Self>> {
        Ok(Self::new())
    }
}

impl Default for CalculatorToolSet {
    fn default() -> Self {
        Self
    }
}

impl Instructable for CalculatorToolSet {
    /// Go `Instructions`.
    fn instructions(&self) -> String {
        r#"## Calculator

Use calculate for numerical calculations instead of doing arithmetic yourself.
Pass a single expression with decimal numbers, parentheses, +, -, *, /, %, or ^.
Powers use integer exponents and associate right-to-left; -2^2 means -(2^2).
% is integer remainder, not a percentage: write 15 / 100 for 15%.
Scientific notation such as 1.5e3 is supported. Variables and functions are not.
The result field is always exact. When approximate is true, decimal is rounded
(to 20 decimal places); use the exact fraction in result for further calculations."#
            .to_string()
    }
}

/// Go `(*ToolSet).calculate`: the receiver carries no state, so the handler
/// closure calls the free function instead of capturing a toolset.
fn calculate(ctx: &Context, args: Args) -> ToolCallResult {
    let value = match evaluate::evaluate(ctx, &args.expression) {
        Ok(value) => value,
        // Go `tools.ResultError(err.Error())`.
        Err(e) => return ToolCallResult::error(e.to_string()),
    };

    let (places, exact) = value.float_prec();
    if !exact {
        return result_json(&CalcResult {
            result: value.rat_string(),
            decimal: value.float_string(20),
            approximate: true,
        });
    }

    let decimal = value.float_string(places);
    result_json(&CalcResult {
        result: decimal.clone(),
        decimal,
        approximate: false,
    })
}

#[async_trait]
impl ToolSet for CalculatorToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        let handler = new_handler(args_schema(), |_ctx: Context, args: Args| async move {
            Ok(calculate(&_ctx, args))
        });
        Ok(vec![Tool {
            name: TOOL_NAME_CALCULATE.into(),
            category: CATEGORY.into(),
            description: "Calculate an arithmetic expression using exact rational arithmetic, avoiding floating-point rounding and integer overflow. Supports +, -, *, /, integer remainder %, integer powers ^, parentheses, and scientific notation. No code execution or side effects. Returns an exact result plus a decimal representation, explicitly marked when rounded.".into(),
            parameters: args_schema(),
            output_schema: result_schema(),
            handler: Some(handler),
            annotations: ToolAnnotations {
                title: "Calculate".into(),
                read_only_hint: Some(true),
                idempotent_hint: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

#[cfg(test)]
#[path = "calculator_tests.rs"]
mod tests;
