//! Port of `pkg/tui/components/tool/plantool`: renders the single-plan
//! write/status plan tool calls (write_plan, set_plan_status,
//! get_plan_status, update_plan_from_file, export_plan_to_file). It
//! surfaces the plan's status (and title) right next to the tool call,
//! so a reader can see a plan's lifecycle at a glance instead of
//! hunting for it in the JSON body.
//!
//! read_plan, list_plans and delete_plan intentionally keep the
//! default renderer: read_plan is meant to show the full plan body,
//! list_plans returns many plans, and delete_plan has no status to
//! surface.

use std::sync::{Arc, Mutex};

use serde::Deserialize;

use crate::animation::Runtime;
use crate::components::toolcommon;
use crate::core::layout::Model;
use crate::service::SessionStateReader;
use crate::types::{Message, ToolStatus};

/// Go's `nameArg`.
#[derive(Deserialize)]
struct NameArg {
    name: String,
}

/// Go's `planResult`: Plan, StatusView and ExportResult all share this
/// shape, so one decode covers every single-plan tool.
#[derive(Deserialize)]
struct PlanResult {
    #[serde(default)]
    title: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    revision: i64,
}

/// Go's `plantool.New`: the plan name from the call arguments, plus a
/// compact title/status/revision summary from the result.
pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    let render: toolcommon::Renderer = toolcommon::simple_renderer_with_result(
        toolcommon::extract_field::<NameArg, _>(|a: NameArg| a.name),
        extract_summary,
    );
    Box::new(toolcommon::new_base(ar, msg, session_state, render))
}

/// Go's `plantool.extractName` (Go only exercises it from its test).
#[allow(dead_code)]
pub(super) fn extract_name(args: &str) -> String {
    toolcommon::extract_field::<NameArg, _>(|a: NameArg| a.name)(args)
}

/// Go's `plantool.extractSummary`.
pub(super) fn extract_summary(msg: &Message) -> String {
    // On failure, surface the backend message verbatim (e.g. a version
    // conflict): that is exactly what the reader needs in order to react.
    if msg.tool_status == ToolStatus::Error {
        return msg.content.clone();
    }

    let r: PlanResult = match serde_json::from_str(&msg.content) {
        Ok(value) => value,
        Err(_) => return String::new(),
    };

    let mut parts: Vec<String> = Vec::new();
    if !r.title.is_empty() {
        // Go's %q; JSON quoting matches for the printable-ASCII cases
        // the tests exercise (Deviation 43 for exotic control chars).
        parts.push(serde_json::Value::String(r.title).to_string());
    }
    if !r.status.is_empty() {
        parts.push(format!("[{}]", r.status));
    }
    if r.revision > 0 {
        parts.push(format!("rev {}", r.revision));
    }
    parts.join(" ")
}
