//! Port of `pkg/config/latest/hooks.go` plus the hook validators from
//! types.go (`HookMatcherConfig.validate`, `HookDefinition.validate`).

use super::types::{HookDefinition, HookMatcherConfig, HooksConfig};
use super::{EvaluatorPolicy, HookDefinitions, HookMatcherConfigs, RoutingPolicy};
use crate::godur::GoDuration;
use crate::hook_events::{self, Contract};

/// Event field order of Go `HooksConfig` (reflection order), which decides
/// iteration and therefore which validation error surfaces first.
macro_rules! hook_events {
    ($m:ident) => {
        $m! {
            defs prompt_file_guard,
            defs skill_content_guard,
            matchers pre_tool_use,
            matchers post_tool_use,
            matchers permission_request,
            defs session_start,
            defs user_prompt_submit,
            defs user_steering_messages_submit,
            defs user_followup_submit,
            defs turn_start,
            defs turn_end,
            defs before_llm_call,
            defs after_llm_call,
            defs session_end,
            defs pre_compact,
            defs subagent_stop,
            defs on_user_input,
            defs stop,
            defs notification,
            defs on_error,
            defs on_max_iterations,
            defs on_agent_switch,
            defs on_session_resume,
            defs on_tool_approval_decision,
            defs before_compaction,
            defs after_compaction,
            matchers tool_response_transform,
            matchers tool_input_transform,
            matchers tool_guard,
            defs before_agent_run,
            defs after_agent_complete,
            defs worktree_create,
        }
    };
}

macro_rules! as_matchers {
    (defs, $v:expr) => {
        HookMatcherConfigs(vec![HookMatcherConfig {
            hooks: $v.clone(),
            ..Default::default()
        }])
    };
    (matchers, $v:expr) => {
        $v.clone()
    };
}

macro_rules! events_impl {
    ($($kind:ident $field:ident,)*) => {
        impl HooksConfig {
            /// Populated hook events with their persisted names, in Go field
            /// order. Flat events are wrapped as a single matcher.
            pub fn events(this: Option<&Self>) -> Vec<(&'static str, HookMatcherConfigs)> {
                let Some(h) = this else { return Vec::new() };
                let mut out = Vec::new();
                $(
                    if !h.$field.is_empty() {
                        out.push((stringify!($field), as_matchers!($kind, h.$field)));
                    }
                )*
                out
            }
        }
    };
}

hook_events!(events_impl);

impl HooksConfig {
    pub fn is_empty(this: Option<&Self>) -> bool {
        Self::events(this).is_empty()
    }

    /// Checks hook definitions and event-specific options.
    pub fn validate(&self) -> Result<(), String> {
        for (event, matchers) in Self::events(Some(self)) {
            let Some(contract) = hook_events::lookup(event) else {
                return Err(format!("hooks.{event}: unknown event"));
            };
            let all_hooks = || matchers.iter().flat_map(|m| m.hooks.iter());
            if !contract.can_block && all_hooks().any(|h| h.on_error == "block") {
                return Err(format!(
                    "hooks.{event}: on_error block is not supported by this event"
                ));
            }
            for hook in all_hooks().filter(|h| h.r#type == "model") {
                if hook.schema == "guard_decision" && !contract.can_block {
                    return Err(format!(
                        "hooks.{event}: guard_decision requires a blocking event"
                    ));
                }
                if hook.schema == "pre_tool_use_decision" && !contract.permission() {
                    return Err(format!(
                        "hooks.{event}: pre_tool_use_decision requires an approval event"
                    ));
                }
                if (event == "skill_content_guard" || event == "prompt_file_guard")
                    && hook.schema != "guard_decision"
                {
                    return Err(format!(
                        "hooks.{event}: model hooks require schema guard_decision"
                    ));
                }
            }
            for (i, matcher) in matchers.iter().enumerate() {
                for hook in matcher.hooks.iter() {
                    validate_evaluator_placement(event, &contract, hook)?;
                    if contract.control && hook.r#type == "model" {
                        return Err(format!(
                            "hooks.{event}: model hooks cannot select routes; use a command or choice evaluator"
                        ));
                    }
                    if hook.routing_policy.is_some() && !contract.control {
                        return Err(format!(
                            "hooks.{event}: routing_policy is only supported on before_agent_run and after_agent_complete"
                        ));
                    }
                }
                if contract.tool_matched {
                    matcher.validate(event, i)?;
                } else {
                    for (j, hook) in matcher.hooks.iter().enumerate() {
                        hook.validate(event, j)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn validate_evaluator_placement(
    event: &str,
    contract: &Contract,
    hook: &HookDefinition,
) -> Result<(), String> {
    if hook.r#type != "evaluator" {
        return Ok(());
    }
    if contract.control {
        if hook.evaluator_policy.is_some() {
            return Err(format!("hooks.{event}: evaluator hooks on this event use routing_policy, not evaluator_policy"));
        }
    } else if event == "tool_guard" {
        if hook.routing_policy.is_some() {
            return Err(format!("hooks.{event}: evaluator hooks on tool_guard use evaluator_policy, not routing_policy"));
        }
    } else {
        return Err(format!(
            "hooks.{event}: evaluator hooks are only supported on tool_guard, before_agent_run, and after_agent_complete"
        ));
    }
    Ok(())
}

impl HookMatcherConfig {
    pub(crate) fn validate(&self, event: &str, index: usize) -> Result<(), String> {
        if self.preempt_yolo.is_some() && event != "pre_tool_use" {
            return Err(format!(
                "hooks.{event}[{index}]: preempt_yolo is only valid on pre_tool_use"
            ));
        }
        if !self.matcher.is_empty() && self.matcher != "*" {
            if let Err(e) = regex::Regex::new(&format!("^(?:{})$", self.matcher)) {
                return Err(format!("hooks.{event}[{index}]: invalid matcher: {e}"));
            }
        }
        if self.hooks.is_empty() {
            return Err(format!(
                "hooks.{event}[{index}]: at least one hook is required"
            ));
        }
        for (i, hook) in self.hooks.iter().enumerate() {
            hook.validate(&format!("{event}[{index}].hooks"), i)?;
        }
        Ok(())
    }
}

impl HookDefinition {
    /// Timeout in seconds; non-positive means the 60s default.
    pub fn get_timeout(&self) -> GoDuration {
        if self.timeout <= 0 {
            GoDuration::from_secs(60)
        } else {
            GoDuration::from_secs(self.timeout)
        }
    }

    pub fn display_name(&self) -> &str {
        if !self.name.is_empty() {
            &self.name
        } else if !self.command.is_empty() {
            &self.command
        } else {
            &self.r#type
        }
    }

    pub(crate) fn validate(&self, prefix: &str, index: usize) -> Result<(), String> {
        let at = format!("hooks.{prefix}[{index}]");
        if !matches!(self.on_error.as_str(), "" | "warn" | "ignore" | "block") {
            return Err(format!("{at}: on_error must be warn, ignore, or block"));
        }
        if self.timeout < 0 {
            return Err(format!("{at}: timeout must not be negative"));
        }
        if self.r#type.is_empty() {
            return Err(format!("{at}: type is required"));
        }
        if self.r#type != "evaluator"
            && (!self.evaluator.is_empty()
                || self.evaluator_policy.is_some()
                || self.routing_policy.is_some())
        {
            return Err(format!("{at}: evaluator fields require type evaluator"));
        }
        match self.r#type.as_str() {
            "command" if self.command.is_empty() => Err(format!("{at}: command is required for command hooks")),
            "builtin" if self.command.is_empty() => Err(format!("{at}: command must name the builtin to invoke")),
            "command" | "builtin" => Ok(()),
            "evaluator" => {
                if self.evaluator.trim().is_empty() {
                    return Err(format!("{at}: evaluator is required"));
                }
                if self.evaluator_policy.is_some() && self.routing_policy.is_some() {
                    return Err(format!("{at}: evaluator_policy and routing_policy are mutually exclusive"));
                }
                let res = if self.routing_policy.is_some() {
                    RoutingPolicy::validate(self.routing_policy.as_ref())
                } else {
                    EvaluatorPolicy::validate(self.evaluator_policy.as_ref())
                };
                res.map_err(|e| format!("{at}: {e}"))
            }
            "model" => {
                if self.model.is_empty() {
                    return Err(format!("{at}: model is required for model hooks (e.g. 'openai/gpt-4o-mini')"));
                }
                if self.prompt.is_empty() {
                    return Err(format!("{at}: prompt is required for model hooks"));
                }
                Ok(())
            }
            t => Err(format!(
                "{at}: unsupported hook type '{t}' (supported: 'command', 'builtin', 'model', 'evaluator')"
            )),
        }
    }
}

impl HookDefinitions {
    pub fn iter_hooks(&self) -> impl Iterator<Item = &HookDefinition> {
        self.0.iter()
    }
}
