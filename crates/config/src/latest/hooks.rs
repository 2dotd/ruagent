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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Port of Go TestHooksConfigClone. Go's `Clone` is a pointer-receiver
    /// method (nil → nil); the Rust analogue is `Option<HooksConfig>` cloning.
    /// Rust `Clone` is always deep, so the "empty" row's NotSame assertion is
    /// unrepresentable (no pointer identity); equality is asserted instead.
    #[test]
    fn hooks_config_clone() {
        // nil
        let none: Option<HooksConfig> = None;
        assert_eq!(none.clone(), None);

        // empty
        let cfg = HooksConfig::default();
        let cloned = cfg.clone();
        assert_eq!(cfg, cloned);

        // nested data
        let cfg = HooksConfig {
            turn_start: HookDefinitions(vec![HookDefinition {
                r#type: "builtin".into(),
                command: "add_context".into(),
                args: vec!["original".into()],
                env: BTreeMap::from([("KEY".to_string(), "original".to_string())]),
                ..Default::default()
            }]),
            pre_tool_use: HookMatcherConfigs(vec![HookMatcherConfig {
                matcher: "shell".into(),
                preempt_yolo: Some(true),
                hooks: HookDefinitions(vec![HookDefinition {
                    r#type: "builtin".into(),
                    command: "add_context".into(),
                    args: vec!["matched".into()],
                    ..Default::default()
                }]),
            }]),
            tool_guard: HookMatcherConfigs(vec![HookMatcherConfig {
                hooks: HookDefinitions(vec![HookDefinition {
                    r#type: "evaluator".into(),
                    evaluator: "safe".into(),
                    evaluator_policy: Some(EvaluatorPolicy {
                        decisions: BTreeMap::from([("true".to_string(), "allow".to_string())]),
                        min_probability: 0.9,
                        fallback: "deny".into(),
                    }),
                    ..Default::default()
                }]),
                ..Default::default()
            }]),
            before_agent_run: HookDefinitions(vec![HookDefinition {
                r#type: "evaluator".into(),
                evaluator: "route".into(),
                routing_policy: Some(RoutingPolicy {
                    routes: BTreeMap::from([("coding".to_string(), "coder".to_string())]),
                    min_probability: 0.8,
                }),
                ..Default::default()
            }]),
            ..Default::default()
        };
        let mut cloned = cfg.clone();
        assert_eq!(cfg, cloned);
        cloned.turn_start[0].command = "changed".into();
        cloned.turn_start[0].args[0] = "changed".into();
        cloned.turn_start[0].env.insert("KEY".into(), "changed".into());
        cloned.pre_tool_use[0].matcher = "changed".into();
        cloned.pre_tool_use[0].preempt_yolo = Some(false);
        cloned.pre_tool_use[0].hooks[0].args[0] = "changed".into();
        cloned.tool_guard[0].hooks[0]
            .evaluator_policy
            .as_mut()
            .unwrap()
            .decisions
            .insert("true".into(), "deny".into());
        cloned.tool_guard[0].hooks[0]
            .evaluator_policy
            .as_mut()
            .unwrap()
            .min_probability = 0.1;
        cloned.before_agent_run[0]
            .routing_policy
            .as_mut()
            .unwrap()
            .routes
            .insert("coding".into(), "changed".into());
        cloned.before_agent_run[0]
            .routing_policy
            .as_mut()
            .unwrap()
            .min_probability = 0.1;

        assert_eq!(cfg.turn_start[0].command, "add_context");
        assert_eq!(cfg.turn_start[0].args, vec!["original"]);
        assert_eq!(
            cfg.turn_start[0].env,
            BTreeMap::from([("KEY".to_string(), "original".to_string())])
        );
        assert_eq!(cfg.pre_tool_use[0].matcher, "shell");
        assert_eq!(cfg.pre_tool_use[0].preempt_yolo, Some(true));
        assert_eq!(cfg.pre_tool_use[0].hooks[0].args, vec!["matched"]);
        assert_eq!(
            cfg.tool_guard[0].hooks[0].evaluator_policy,
            Some(EvaluatorPolicy {
                decisions: BTreeMap::from([("true".to_string(), "allow".to_string())]),
                min_probability: 0.9,
                fallback: "deny".into(),
            })
        );
        assert_eq!(
            cfg.before_agent_run[0].routing_policy,
            Some(RoutingPolicy {
                routes: BTreeMap::from([("coding".to_string(), "coder".to_string())]),
                min_probability: 0.8,
            })
        );
    }

    /// Port of Go TestHooksEventsEmpty.
    #[test]
    fn hooks_events_empty() {
        let configs: Vec<Option<HooksConfig>> = vec![
            None,
            Some(HooksConfig::default()),
            Some(HooksConfig {
                pre_tool_use: HookMatcherConfigs::default(),
                session_start: HookDefinitions::default(),
                ..Default::default()
            }),
        ];
        for cfg in &configs {
            let events = HooksConfig::events(cfg.as_ref());
            assert!(events.is_empty(), "unexpected events: {events:?}");
            assert!(HooksConfig::is_empty(cfg.as_ref()));
        }
    }

    /// Port of Go TestHooksEvents. Empty events are skipped; flat
    /// HookDefinitions are wrapped as a single matcher; iteration follows Go
    /// field order (pre_tool_use before session_start).
    #[test]
    fn hooks_events() {
        let cfg = HooksConfig {
            pre_tool_use: HookMatcherConfigs(vec![
                HookMatcherConfig {
                    matcher: "shell".into(),
                    preempt_yolo: Some(true),
                    hooks: HookDefinitions(vec![HookDefinition {
                        command: "check".into(),
                        ..Default::default()
                    }]),
                },
                HookMatcherConfig {
                    matcher: "edit_file".into(),
                    hooks: HookDefinitions(vec![HookDefinition {
                        command: "validate".into(),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
            ]),
            post_tool_use: HookMatcherConfigs::default(),
            session_start: HookDefinitions(vec![
                HookDefinition { command: "setup".into(), ..Default::default() },
                HookDefinition { command: "log".into(), ..Default::default() },
            ]),
            ..Default::default()
        };

        let events = HooksConfig::events(Some(&cfg));
        let names: Vec<&str> = events.iter().map(|(n, _)| *n).collect();
        assert_eq!(names, vec!["pre_tool_use", "session_start"]);
        assert_eq!(events[0].1, cfg.pre_tool_use);
        assert_eq!(
            events[1].1,
            HookMatcherConfigs(vec![HookMatcherConfig {
                hooks: cfg.session_start.clone(),
                ..Default::default()
            }])
        );
        assert!(!HooksConfig::is_empty(Some(&cfg)));
    }

    /// Port of Go TestHooksEventsStopEarly. Go's `Events()` is an `iter.Seq2`
    /// whose callback can stop iteration; the Rust port returns a Vec, so the
    /// observable invariant is that the first yielded event is pre_tool_use
    /// with the exact matchers (what an early-stopping consumer would see).
    #[test]
    fn hooks_events_stop_early() {
        let cfg = HooksConfig {
            pre_tool_use: HookMatcherConfigs(vec![HookMatcherConfig {
                hooks: HookDefinitions(vec![HookDefinition {
                    command: "check".into(),
                    ..Default::default()
                }]),
                ..Default::default()
            }]),
            session_start: HookDefinitions(vec![HookDefinition {
                command: "setup".into(),
                ..Default::default()
            }]),
            ..Default::default()
        };
        let events = HooksConfig::events(Some(&cfg));
        // Go's callback returns false after the first yield, so a consumer
        // observes exactly one event (calls == 1); the Rust Vec API has no
        // early-exit, so the same invariant is asserted on the first entry.
        let (name, matchers) = events.first().expect("first event");
        assert_eq!(*name, "pre_tool_use");
        assert_eq!(matchers, &cfg.pre_tool_use);
    }

    /// Port of Go TestHooksValidateContracts (all 6 rows). Go unmarshals the
    /// YAML snippet directly into HooksConfig; Rust uses the same strict
    /// decoder. Go fixtures write `command: true` (goccy coerces the bool to
    /// "true"); Rust quotes it so the parsed value is identical.
    #[test]
    fn hooks_validate_contracts() {
        let cases: &[(&str, &str, &str)] = &[
            (
                "matcher",
                "pre_tool_use: [{matcher: \"[\", hooks: [{type: command, command: \"true\"}]}]",
                "invalid matcher",
            ),
            (
                "policy",
                "turn_start: [{type: command, command: \"true\", on_error: blok}]",
                "on_error must",
            ),
            (
                "negative timeout",
                "turn_start: [{type: command, command: \"true\", timeout: -1}]",
                "timeout must",
            ),
            (
                "unsupported block",
                "stop: [{type: command, command: \"true\", on_error: block}]",
                "not supported",
            ),
            (
                "invalid lane",
                "post_tool_use: [{preempt_yolo: false, hooks: [{type: command, command: \"true\"}]}]",
                "only valid on pre_tool_use",
            ),
            (
                "strict output",
                "before_llm_call: [{type: command, command: \"true\", strict_output: true, on_error: block}]",
                "",
            ),
        ];
        for (name, src, want) in cases {
            let cfg: HooksConfig =
                crate::strict::from_slice(src.as_bytes()).expect("valid YAML fixture");
            let err = cfg.validate().err();
            if want.is_empty() {
                assert!(err.is_none(), "case {name}: unexpected {err:?}");
                assert!(cfg.before_llm_call[0].strict_output, "case {name}");
            } else {
                let e = err.unwrap_or_else(|| panic!("case {name}: expected error"));
                assert!(e.contains(want), "case {name}: {e:?} lacks {want:?}");
            }
        }
    }

    /// Port of Go TestModelGuardConfiguration (all 10 rows). Go parses a flat
    /// YAML list for every event and then replaces post_tool_use with a
    /// proper matcher entry (tool-matched events use matcher entries rather
    /// than a flat list); the Rust port builds the structs directly, which is
    /// the same post-parse state for every row.
    #[test]
    fn model_guard_configuration() {
        let cases: &[(&str, &str, bool)] = &[
            ("prompt_file_guard", "guard_decision", true),
            ("prompt_file_guard", "", false),
            ("prompt_file_guard", "pre_tool_use_decision", false),
            ("skill_content_guard", "guard_decision", true),
            ("skill_content_guard", "", false),
            ("skill_content_guard", "pre_tool_use_decision", false),
            ("post_tool_use", "guard_decision", true),
            ("post_tool_use", "pre_tool_use_decision", false),
            ("turn_start", "guard_decision", false),
            ("turn_start", "", true),
        ];
        for (event, schema, valid) in cases {
            let hook = HookDefinition {
                r#type: "model".into(),
                model: "test/model".into(),
                prompt: "check".into(),
                system_prompt: "policy".into(),
                schema: schema.to_string(),
                ..Default::default()
            };
            let mut cfg = HooksConfig::default();
            match *event {
                "prompt_file_guard" => cfg.prompt_file_guard = HookDefinitions(vec![hook]),
                "skill_content_guard" => cfg.skill_content_guard = HookDefinitions(vec![hook]),
                "post_tool_use" => {
                    cfg.post_tool_use = HookMatcherConfigs(vec![HookMatcherConfig {
                        hooks: HookDefinitions(vec![hook]),
                        ..Default::default()
                    }])
                }
                "turn_start" => cfg.turn_start = HookDefinitions(vec![hook]),
                other => panic!("unknown event {other}"),
            }
            let r = cfg.validate();
            if *valid {
                assert!(r.is_ok(), "case {event}/{schema}: unexpected {r:?}");
            } else {
                assert!(r.is_err(), "case {event}/{schema}: expected error");
            }
        }
    }

    // ------------------------------------------------------------------
    // Flexible hook forms (Go pkg/config/latest/hooks_flexible_test.go;
    // the list-or-one deserializers live in flex.rs).
    // ------------------------------------------------------------------

    /// Port of Go TestHookDefinitions_UnmarshalYAML (all 3 rows).
    #[test]
    fn hook_definitions_unmarshal_yaml() {
        let cases: &[(&str, &str, &str)] = &[
            (
                "list form",
                "stop:\n  - type: command\n    command: echo one\n  - type: command\n    command: echo two\n",
                "",
            ),
            (
                "single mapping form",
                "stop:\n  type: command\n  command: echo one\n",
                "",
            ),
            ("scalar is rejected", "stop: echo one\n", "hook event must be a hook or a list of hooks"),
        ];
        for (name, src, want) in cases {
            let r: Result<HooksConfig, _> = crate::strict::from_slice(src.as_bytes());
            if !want.is_empty() {
                let e = r.expect_err(&format!("case {name}: expected error")).to_string();
                assert!(e.contains(want), "case {name}: {e:?} lacks {want:?}");
                continue;
            }
            let cfg = r.unwrap_or_else(|e| panic!("case {name}: unexpected error: {e}"));
            let want_hooks = if *name == "list form" {
                HookDefinitions(vec![
                    HookDefinition { r#type: "command".into(), command: "echo one".into(), ..Default::default() },
                    HookDefinition { r#type: "command".into(), command: "echo two".into(), ..Default::default() },
                ])
            } else {
                HookDefinitions(vec![HookDefinition {
                    r#type: "command".into(),
                    command: "echo one".into(),
                    ..Default::default()
                }])
            };
            assert_eq!(cfg.stop, want_hooks, "case {name}");
        }
    }

    /// Port of Go TestHookMatcherConfigs_UnmarshalYAML.
    #[test]
    fn hook_matcher_configs_unmarshal_yaml() {
        let single = "pre_tool_use:\n  matcher: shell\n  hooks:\n    type: command\n    command: echo check\n";
        let cfg: HooksConfig =
            crate::strict::from_slice(single.as_bytes()).expect("single matcher form");
        assert_eq!(cfg.pre_tool_use.len(), 1);
        assert_eq!(cfg.pre_tool_use[0].matcher, "shell");
        assert_eq!(
            cfg.pre_tool_use[0].hooks,
            HookDefinitions(vec![HookDefinition {
                r#type: "command".into(),
                command: "echo check".into(),
                ..Default::default()
            }])
        );

        let bad: Result<HooksConfig, _> =
            crate::strict::from_slice(b"pre_tool_use: shell\n");
        let e = bad.expect_err("scalar matcher: expected error").to_string();
        assert!(
            e.contains("hook event must be a matcher or a list of matchers"),
            "{e:?}"
        );
    }

    /// Port of Go TestHookDefinitions_UnmarshalJSON: a list and a single
    /// mapping decode to the same HooksConfig.
    #[test]
    fn hook_definitions_unmarshal_json() {
        let from_list: HooksConfig = serde_json::from_str(
            r#"{"stop":[{"type":"command","command":"echo one"}]}"#,
        )
        .expect("list form");
        let from_mapping: HooksConfig = serde_json::from_str(
            r#"{"stop":{"type":"command","command":"echo one"}}"#,
        )
        .expect("mapping form");
        assert_eq!(from_list, from_mapping);
    }

    /// Port of Go TestHookDefinitions_MarshalAsList: the single-mapping form
    /// serializes back as a list.
    #[test]
    fn hook_definitions_marshal_as_list() {
        let cfg: HooksConfig = crate::strict::from_slice(
            b"stop:\n  type: command\n  command: echo one\n",
        )
        .expect("single mapping form");
        let out = serde_yaml::to_string(&cfg).expect("marshal");
        assert!(out.contains("stop:\n- type: command\n"), "{out:?}");
    }
}
