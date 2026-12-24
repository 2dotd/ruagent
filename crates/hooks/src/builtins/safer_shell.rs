//! Port of `builtins/safer_shell.go`: a deprecated labeller shim.

use std::sync::Once;

use ruagent_core::context::Context;
use ruagent_support::safety::{classify_command, command_arg, is_command_tool};

use super::BuiltinResult;
use crate::config::{Config, HOOK_TYPE_BUILTIN};
use crate::types::{EventType, HookSpecificOutput, Input, Output};

/// Deprecated: the runtime classifies shell commands natively.
pub const SAFER_SHELL: &str = "safer_shell";

static WARN: Once = Once::new();

fn warn_once() {
    WARN.call_once(|| {
        tracing::warn!(
            "The safer_shell hook is deprecated and no longer blocks or asks; it only attaches classification metadata. Approval is decided by the session's safety mode and permission rules — use a custom pre_tool_use hook with an explicit decision if you relied on safer_shell to enforce."
        )
    });
}

/// Go `WarnIfSaferShellConfigured`: warn at config build time.
pub fn warn_if_safer_shell_configured(cfg: Option<&Config>) {
    let Some(cfg) = cfg else { return };
    let pinned = cfg
        .pre_tool_use
        .iter()
        .flat_map(|m| m.hooks.iter())
        .any(|h| h.r#type == HOOK_TYPE_BUILTIN && h.command == SAFER_SHELL);
    if pinned {
        warn_once();
    }
}

/// Pure labeller: classification metadata, never a verdict.
pub(crate) fn safer_shell(_: &Context, input: &Input, _: &[String]) -> BuiltinResult {
    if input.hook_event_name != EventType::PRE_TOOL_USE {
        return Ok(None);
    }
    warn_once();
    if !is_command_tool(&input.tool_name) {
        return Ok(None);
    }
    let (command, _) = command_arg(&input.tool_input);
    Ok(Some(Output {
        hook_specific_output: Some(HookSpecificOutput {
            hook_event_name: EventType::PRE_TOOL_USE,
            metadata: Some(classify_command(&command).metadata()),
            ..Default::default()
        }),
        ..Default::default()
    }))
}
