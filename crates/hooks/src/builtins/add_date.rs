//! Port of `builtins/add_date.go`.

use ruagent_core::context::Context;

use super::BuiltinResult;
use crate::types::{EventType, Input, InstructionContext, Output};

pub const ADD_DATE: &str = "add_date";

/// Today's date as turn_start instruction context.
pub(crate) fn add_date(_: &Context, _: &Input, _: &[String]) -> BuiltinResult {
    let date = chrono::Local::now().format("%Y-%m-%d").to_string();
    Ok(Some(Output::instruction_context(
        EventType::TURN_START,
        InstructionContext {
            key: "core/date".into(),
            label: "date".into(),
            content: format!("Today's date: {date}"),
            changed_content: format!("Today's date is now: {date}"),
            ..Default::default()
        },
    )))
}
