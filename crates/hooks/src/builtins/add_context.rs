//! Port of `builtins/add_context.go` (+ `_off.go`).

use anyhow::anyhow;
use ruagent_core::context::Context;

use super::BuiltinResult;
use crate::types::Input;
#[cfg(feature = "hook-templates")]
use crate::types::Output;

pub const ADD_CONTEXT: &str = "add_context";

/// Renders each arg as a template over the input (`missingkey=error`) and
/// joins the non-blank results as additional context.
#[cfg(feature = "hook-templates")]
pub(crate) fn add_context(_: &Context, input: &Input, args: &[String]) -> BuiltinResult {
    use crate::model_prompt::input_data;
    use crate::template::{Funcs, Template};

    if args.is_empty() {
        return Ok(None);
    }
    let data = input_data(input);
    let mut contents = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        let tpl = Template::parse(ADD_CONTEXT, arg, Funcs::default())
            .map_err(|e| anyhow!("add_context: parse arg {}: {e}", i + 1))?
            .missing_key_error();
        let content = tpl
            .execute(&data)
            .map_err(|e| anyhow!("add_context: render arg {}: {e}", i + 1))?;
        if !content.trim().is_empty() {
            contents.push(content);
        }
    }
    Ok(Output::additional_context(
        input.hook_event_name.clone(),
        contents.join("\n"),
    ))
}

#[cfg(not(feature = "hook-templates"))]
pub(crate) fn add_context(_: &Context, _: &Input, _: &[String]) -> BuiltinResult {
    Err(anyhow!("add_context: {}", crate::config::ERR_HOOK_TEMPLATES_DISABLED))
}
