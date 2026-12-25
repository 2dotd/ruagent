//! Port of `pkg/hooks/contracts_test.go`.

use std::collections::HashMap;
use std::path::Path;

use ruagent_config::hook_events::{self, Contract, Rewrite};
use ruagent_core::tools::DocumentContent;
use serde_json::{Map, Value};

use super::helpers::*;
use crate::config::Config;
use crate::executor::Executor;
use crate::protocol::validate_output;
use crate::types::{
    Decision, EventType, HookSpecificOutput, Input, Output, Transition, TRANSITION_ACTION_ROUTE,
};

#[test]
fn event_contracts_match_configuration_and_schema() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docker-agent/agent-schema.json");
    let Ok(data) = std::fs::read(&path) else {
        eprintln!("skipping: reference schema not found at {}", path.display());
        return;
    };
    let schema: Value = serde_json::from_slice(&data).unwrap();
    let props = schema["definitions"]["HooksConfig"]["properties"]
        .as_object()
        .expect("HooksConfig properties");

    let mut contracts: HashMap<&str, Contract> = HashMap::new();
    for c in hook_events::all() {
        assert!(!contracts.contains_key(c.name), "duplicate contract {}", c.name);
        contracts.insert(c.name, *c);
        assert!(props.contains_key(c.name), "schema lacks {}", c.name);
        if c.fail_closed {
            assert!(c.can_block, "{} fails closed but cannot block", c.name);
        }
    }

    // Go reflects over Config fields; add_hooks covers every field by name
    // (panicking on unknown ones) and events() reports every populated field.
    let mut cfg = Config::default();
    for name in contracts.keys() {
        add_hooks(&mut cfg, &EventType::new(*name), vec![cmd_hook("true")]);
    }
    let events = Config::events(Some(&cfg));
    assert_eq!(events.len(), contracts.len());
    for (name, _) in &events {
        assert!(contracts.contains_key(name), "{name}");
    }
    assert!(!Config::is_empty(Some(&cfg)));
    cfg.validate().unwrap();
    let exec = Executor::new(Some(&cfg), "", None);
    for name in contracts.keys() {
        assert!(exec.has(&EventType::new(*name)), "{name}");
    }
    assert!(Config::is_empty(None));
}

#[test]
fn strict_output_contract_capabilities() {
    let hso = |h: HookSpecificOutput| Output {
        hook_specific_output: Some(h),
        ..Default::default()
    };
    for c in hook_events::all() {
        let event = EventType::new(c.name);
        let cases: Vec<(&str, Output, bool)> = vec![
            (
                "block",
                Output {
                    decision: "block".into(),
                    ..Default::default()
                },
                c.can_block,
            ),
            (
                "permission",
                hso(HookSpecificOutput {
                    permission_decision: Decision::DENY,
                    ..Default::default()
                }),
                c.permission(),
            ),
            (
                "input",
                hso(HookSpecificOutput {
                    updated_input: Some(Map::new()),
                    ..Default::default()
                }),
                c.rewrite == Rewrite::ToolInput,
            ),
            (
                "response",
                hso(HookSpecificOutput {
                    updated_tool_response: Some(String::new()),
                    ..Default::default()
                }),
                c.rewrite == Rewrite::ToolResponse,
            ),
            (
                "result meta",
                hso(HookSpecificOutput {
                    updated_tool_result_meta: Some(Value::Null),
                    ..Default::default()
                }),
                c.rewrite == Rewrite::ToolResponse,
            ),
            (
                "documents",
                hso(HookSpecificOutput {
                    updated_tool_documents: Some(vec![DocumentContent {
                        name: "notes.md".into(),
                        ..Default::default()
                    }]),
                    ..Default::default()
                }),
                c.rewrite == Rewrite::ToolResponse,
            ),
            (
                "context",
                Output::additional_context(event.clone(), "context").unwrap(),
                c.context,
            ),
            (
                "metadata",
                hso(HookSpecificOutput {
                    metadata: Some(HashMap::new()),
                    ..Default::default()
                }),
                c.metadata,
            ),
            (
                "summary",
                hso(HookSpecificOutput {
                    summary: "summary".into(),
                    ..Default::default()
                }),
                c.summary,
            ),
            (
                "transition",
                hso(HookSpecificOutput {
                    transition: Some(Transition {
                        action: TRANSITION_ACTION_ROUTE.into(),
                        agent: "next".into(),
                    }),
                    ..Default::default()
                }),
                c.control,
            ),
        ];
        for (name, out, allowed) in cases {
            let res = validate_output(&event, &out, true);
            assert_eq!(res.is_ok(), allowed, "{}/{name}: {res:?}", c.name);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn event_contracts_do_not_surface_unused_context() {
    let registry = registry_with("context", |_, input, _| {
        Ok(Output::additional_context(input.hook_event_name.clone(), "unused"))
    });
    for event in [EventType::STOP, EventType::POST_TOOL_USE, EventType::BEFORE_LLM_CALL] {
        let cfg = config_with_flat_hook(&event, builtin("context", &[]));
        let r = Executor::with_registry(Some(&cfg), "", None, Some(registry.clone()))
            .dispatch(&ctx(), &event, &mut Input::default())
            .await
            .unwrap();
        assert!(r.additional_context.is_empty(), "{event}: {r:?}");
    }
}
