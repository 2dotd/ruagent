//! Port of `pkg/hooks/config.go`, `contracts.go` and `hook_templates.go`.

use ruagent_config::hook_events::{self, Contract, Rewrite};
pub use ruagent_config::latest::{
    HookDefinition as Hook, HookMatcherConfig as MatcherConfig, HooksConfig as Config,
};

use crate::types::EventType;

/// Go `HookType` values for [`Hook::r#type`].
pub const HOOK_TYPE_COMMAND: &str = "command";
pub const HOOK_TYPE_BUILTIN: &str = "builtin";
pub const HOOK_TYPE_MODEL: &str = "model";
pub const HOOK_TYPE_EVALUATOR: &str = "evaluator";

/// Go `ErrHookTemplatesDisabled` text.
pub const ERR_HOOK_TEMPLATES_DISABLED: &str =
    "template-based hooks are not available in this build (docker_agent_no_hook_templates)";

/// Go `EventContract`: the public contract, adjusted for internal lanes.
/// Unknown events yield a contract with an empty name.
pub fn event_contract(event: &EventType) -> Contract {
    if *event == EventType::PRE_TOOL_USE_PRE_YOLO {
        let mut c = hook_events::lookup(EventType::PRE_TOOL_USE.as_str()).unwrap_or_default();
        c.rewrite = Rewrite::None;
        c.metadata = true;
        return c;
    }
    hook_events::lookup(event.as_str()).unwrap_or_default()
}

/// A builtin hook entry (Go `builtinHook`).
pub fn builtin_hook(name: &str, args: &[String]) -> Hook {
    Hook {
        r#type: HOOK_TYPE_BUILTIN.into(),
        command: name.into(),
        args: args.to_vec(),
        ..Default::default()
    }
}
