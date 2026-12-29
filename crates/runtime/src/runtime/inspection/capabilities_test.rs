//! Tests for `capabilities.rs` (Go has none; these pin the two shapes).

use ruagent_config::latest::HarnessConfig;

use super::*;
use crate::agent::Agent;

#[test]
fn nil_agent_has_no_capabilities() {
    assert_eq!(None, capabilities(None));
}

#[test]
fn native_agent_supports_every_docker_agent_feature() {
    let a = Agent::new("root", "");
    assert_eq!(
        Some(ExecutionCapabilities {
            mode: EXECUTION_MODE_NATIVE.into(),
            tool_execution: TOOL_EXECUTION_DOCKER_AGENT.into(),
            tool_approval: TOOL_APPROVAL_DOCKER_AGENT_POLICY.into(),
            budget_supported: true,
            compaction_supported: true,
            mid_turn_steering_supported: true,
            prompt_hook_context_supported: true,
        }),
        capabilities(Some(&a))
    );
}

#[test]
fn harness_agent_reports_external_execution_only() {
    let a = Agent::builder("root", "")
        .with_harness(Some(HarnessConfig {
            r#type: "codex".into(),
            ..Default::default()
        }))
        .build();
    assert_eq!(
        Some(ExecutionCapabilities {
            mode: EXECUTION_MODE_HARNESS.into(),
            tool_execution: TOOL_EXECUTION_HARNESS_REPORTED.into(),
            tool_approval: TOOL_APPROVAL_EXTERNAL.into(),
            ..Default::default()
        }),
        capabilities(Some(&a))
    );
}

#[test]
fn capabilities_serialize_with_go_json_names() {
    let v = serde_json::to_value(capabilities(Some(&Agent::new("a", ""))).unwrap()).unwrap();
    for key in [
        "mode",
        "tool_execution",
        "tool_approval",
        "budget_supported",
        "compaction_supported",
        "mid_turn_steering_supported",
        "prompt_hook_context_supported",
    ] {
        assert!(v.get(key).is_some(), "missing {key}: {v}");
    }
}
