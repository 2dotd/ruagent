//! Port of `pkg/tools/builtin/random`. Tool-name constants are frozen API.
//!
//! Go draws from `crypto/rand` with a `big.Int` width so the full int64
//! range (width 2^64) cannot overflow; the Rust port uses the OS-seeded
//! thread RNG (`rand::thread_rng`, ChaCha) and `u128` width arithmetic —
//! same uniformity, same overflow safety. (rand 0.8 has no
//! `StdRng::from_entropy`; `thread_rng` is seeded by the system.)

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use rand::Rng;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolSet};
use ruagent_core::Result;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::handler::new_handler;

/// Go `ToolNameRandomInt`.
pub const TOOL_NAME_RANDOM_INT: &str = "random_int";

/// Go `Args`.
#[derive(Deserialize)]
pub struct Args {
    /// Go `Min *int64` — a null bound reads as missing.
    pub min: Option<i64>,
    /// Go `Max *int64`.
    pub max: Option<i64>,
}

/// Go `MustSchemaFor[Args]()`: pointer fields serialize as
/// `["null", "integer"]` (slice-1 cassette ground truth), both required.
pub fn args_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "min": {"type": ["null", "integer"], "description": "Minimum integer value (inclusive)"},
            "max": {"type": ["null", "integer"], "description": "Maximum integer value (inclusive); must be greater than or equal to min"}
        },
        "required": ["min", "max"],
        "additionalProperties": false
    })
}

/// Go `MustSchemaFor[int64]()`.
pub fn output_schema() -> Value {
    json!({"type": "integer"})
}

pub struct RandomToolSet;

impl RandomToolSet {
    /// Go `New`.
    pub fn new() -> Arc<Self> {
        Arc::new(Self)
    }

    /// Go `CreateToolSet` (used by the toolsets registry).
    pub fn create() -> Result<Arc<Self>> {
        Ok(Self::new())
    }
}

impl Default for RandomToolSet {
    fn default() -> Self {
        Self
    }
}

#[async_trait]
impl ToolSet for RandomToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        let handler = new_handler(args_schema(), |_ctx, a: Args| async move {
            Ok(call_tool(a))
        });
        Ok(vec![Tool {
            name: TOOL_NAME_RANDOM_INT.into(),
            category: "random".into(),
            description: "Generate a uniformly random integer between min and max (both inclusive). Supply both bounds on every call. Negative values are allowed; min must be less than or equal to max.".into(),
            parameters: args_schema(),
            output_schema: output_schema(),
            handler: Some(handler),
            allow_repeated_calls: true,
            annotations: ToolAnnotations {
                read_only_hint: Some(true),
                title: "Random Integer".into(),
                ..Default::default()
            },
            ..Default::default()
        }])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, Self)
    }
}

/// Go `callTool`: both reads are pure, so the `'static` handler closure
/// delegates to this free function.
fn call_tool(params: Args) -> ToolCallResult {
    let (Some(lower), Some(upper)) = (params.min, params.max) else {
        return ToolCallResult::error("min and max are required");
    };
    if lower > upper {
        return ToolCallResult::error("min must be less than or equal to max");
    }
    if lower == upper {
        return ToolCallResult::success(lower.to_string());
    }

    // Big integers keep the inclusive range width from overflowing int64;
    // u128 arithmetic does the same (width <= 2^64 fits).
    let width = ((upper as i128) - (lower as i128) + 1) as u128;
    let mut rng = rand::thread_rng();
    let offset: u128 = rng.gen_range(0..width);
    let value = (offset as i128 + lower as i128) as i64;
    ToolCallResult::success(value.to_string())
}

#[cfg(test)]
#[path = "random_tests.rs"]
mod tests;
