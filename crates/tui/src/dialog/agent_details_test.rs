//! Port of `docker-agent/pkg/tui/dialog/agent_details_test.go`.

use std::collections::BTreeMap;

use ruagent_runtime::runtime::event::{AgentDetails, Usage};

use super::{
    inline_list, render_lines, AgentCommandInfo, AgentConfigInfo, ExecutionCapabilities,
    ToolsetDetail, ToolsetState, EXECUTION_MODE_HARNESS,
};

const EXECUTION_MODE_NATIVE: &str = "native";
const TOOL_EXECUTION_DOCKER_AGENT: &str = "docker-agent";
const TOOL_EXECUTION_HARNESS_REPORTED: &str = "harness-reported";
const TOOL_APPROVAL_DOCKER_AGENT_POLICY: &str = "docker-agent-policy";
const TOOL_APPROVAL_EXTERNAL: &str = "external";
use crate::ansi;
use crate::components::toolcommon::thinking_gauge_value;
use crate::dialog::base::render_title;
use crate::styles;

fn render_agent_details(a: AgentDetails, cfg: AgentConfigInfo) -> String {
    render_agent_details_usage(a, cfg, None)
}

fn render_agent_details_usage(
    a: AgentDetails,
    cfg: AgentConfigInfo,
    usage: Option<&Usage>,
) -> String {
    render_agent_details_cost(a, cfg, usage, None)
}

fn render_agent_details_cost(
    a: AgentDetails,
    cfg: AgentConfigInfo,
    usage: Option<&Usage>,
    cost: Option<f64>,
) -> String {
    ansi::strip(&render_lines(&a, &cfg, usage, cost, 80).join("\n"))
}

#[test]
fn agent_details_dialog_renders_core_fields() {
    let _guard = styles::test_lock();
    let out = render_agent_details(
        AgentDetails {
            name: "root".to_string(),
            description: "Executive assistant that routes work".to_string(),
            provider: "anthropic".to_string(),
            model: "claude-opus-4-8".to_string(),
            thinking: "high".to_string(),
        },
        AgentConfigInfo::default(),
    );

    assert!(out.contains("root"));
    assert!(out.contains("Executive assistant that routes work"));
    assert!(out.contains("Model: anthropic/claude-opus-4-8"));
    assert!(out.contains(&format!(
        "Thinking: {}",
        ansi::strip(&thinking_gauge_value("high"))
    )));
}

#[test]
fn agent_details_dialog_thinking_vocabulary() {
    let _guard = styles::test_lock();
    for thinking in ["high", "adaptive", "8192", "off", ""] {
        let out = render_agent_details(
            AgentDetails {
                name: "agent".to_string(),
                provider: "openai".to_string(),
                model: "gpt-5.4".to_string(),
                thinking: thinking.to_string(),
                ..Default::default()
            },
            AgentConfigInfo::default(),
        );
        if thinking.is_empty() {
            assert!(!out.contains("Thinking:"));
        } else {
            assert!(out.contains(&format!(
                "Thinking: {}",
                ansi::strip(&thinking_gauge_value(thinking))
            )));
        }
    }
}

#[test]
fn agent_details_dialog_renders_config_sections() {
    let _guard = styles::test_lock();
    let with_cfg = render_agent_details(
        AgentDetails {
            name: "root".to_string(),
            provider: "openai".to_string(),
            model: "gpt-5.4".to_string(),
            thinking: "high".to_string(),
            ..Default::default()
        },
        AgentConfigInfo {
            sub_agents: vec!["coder".to_string(), "reviewer".to_string()],
            handoffs: vec!["planner".to_string()],
            skills: vec!["debugging".to_string(), "refactor".to_string()],
            fallbacks: vec!["anthropic/claude-opus-4-8".to_string()],
            ..Default::default()
        },
    );
    assert!(with_cfg.contains("Sub-agents (2): coder, reviewer"));
    assert!(with_cfg.contains("Handoffs (1): planner"));
    assert!(with_cfg.contains("Skills (2): debugging, refactor"));
    assert!(with_cfg.contains("Fallback: anthropic/claude-opus-4-8"));

    let empty = render_agent_details(
        AgentDetails {
            name: "root".to_string(),
            model: "gpt-5.4".to_string(),
            ..Default::default()
        },
        AgentConfigInfo::default(),
    );
    assert!(!empty.contains("Sub-agents ("));
    assert!(!empty.contains("Handoffs ("));
    assert!(!empty.contains("Skills ("));
    assert!(!empty.contains("Toolsets ("));
    assert!(!empty.contains("Limits:"));
    assert!(!empty.contains("Options:"));
    assert!(!empty.contains("Fallback:"));
    assert!(!empty.contains("current agent"));
}

#[test]
fn agent_details_dialog_title_uses_agent_accent_color() {
    let _guard = styles::test_lock();
    styles::set_agent_order(&["root", "helper"]);
    struct ResetOrder;
    impl Drop for ResetOrder {
        fn drop(&mut self) {
            styles::set_agent_order(&[]);
        }
    }
    let _reset = ResetOrder;

    let title_of = |name: &str| -> String {
        render_lines(
            &AgentDetails {
                name: name.to_string(),
                model: "gpt".to_string(),
                ..Default::default()
            },
            &AgentConfigInfo::default(),
            None,
            None,
            80,
        )[0]
        .clone()
    };

    let root = title_of("root");
    let helper = title_of("helper");

    assert_eq!(ansi::strip(&root).trim(), "root");
    assert_eq!(ansi::strip(&helper).trim(), "helper");
    assert_ne!(root, helper);

    let accent = styles::agent_accent_style_for("root").get_foreground();
    let want_style = styles::current()
        .dialog_title_style
        .clone()
        .foreground(accent);
    let want = render_title("root", 80, want_style);
    assert_eq!(root, want);
}

#[test]
fn agent_details_dialog_renders_commands() {
    let _guard = styles::test_lock();
    let mut commands = BTreeMap::new();
    commands.insert(
        "plan".to_string(),
        AgentCommandInfo {
            description: "Hand off to the planner".to_string(),
            agent: "planner".to_string(),
        },
    );
    commands.insert(
        "fix-lint".to_string(),
        AgentCommandInfo {
            description: "Fix linting errors".to_string(),
            agent: String::new(),
        },
    );

    let out = render_agent_details(
        AgentDetails {
            name: "root".to_string(),
            provider: "anthropic".to_string(),
            model: "opus".to_string(),
            thinking: "high".to_string(),
            ..Default::default()
        },
        AgentConfigInfo {
            commands,
            ..Default::default()
        },
    );

    assert!(out.contains("Commands (2)"));
    assert!(out.contains("/fix-lint"));
    assert!(out.contains("Fix linting errors"));
    assert!(out.contains("/plan"));
    assert!(out.contains("Hand off to the planner"));
}

#[test]
fn agent_details_dialog_harness_no_thinking_no_commands() {
    let _guard = styles::test_lock();
    let out = render_agent_details(
        AgentDetails {
            name: "slack".to_string(),
            description: "Slack agent".to_string(),
            model: "claude-code".to_string(),
            ..Default::default()
        },
        AgentConfigInfo::default(),
    );

    assert!(out.contains("slack"));
    assert!(out.contains("Model: claude-code"));
    assert!(!out.contains("Thinking:"));
    assert!(!out.contains("Commands"));
}

#[test]
fn agent_details_dialog_renders_toolsets() {
    let _guard = styles::test_lock();
    let out = render_agent_details(
        AgentDetails {
            name: "root".to_string(),
            model: "gpt-5.4".to_string(),
            ..Default::default()
        },
        AgentConfigInfo {
            toolsets: vec![
                ToolsetDetail {
                    name: "filesystem".to_string(),
                    kind: String::new(),
                    state: ToolsetState::Started,
                    tools: vec!["read_file".to_string(), "write_file".to_string()],
                },
                ToolsetDetail {
                    name: "git".to_string(),
                    kind: String::new(),
                    state: ToolsetState::Stopped,
                    tools: vec!["status".to_string(), "commit".to_string()],
                },
                ToolsetDetail {
                    name: "search".to_string(),
                    kind: "MCP".to_string(),
                    state: ToolsetState::Error,
                    tools: Vec::new(),
                },
            ],
            ..Default::default()
        },
    );

    assert!(out.contains("Toolsets (3)"));
    assert!(out.contains("● filesystem (Built-in) · 2 tools"));
    assert!(out.contains("read_file, write_file"));
    assert!(!out.contains("declared: read_file"));
    assert!(out.contains("○ git (Built-in) · 2 tools"));
    assert!(out.contains("declared: status, commit"));
    assert!(out.contains("⚠ search (MCP)"));
}

#[test]
fn agent_details_dialog_renders_live_state_limits_options_skills() {
    let _guard = styles::test_lock();
    let out = render_agent_details(
        AgentDetails {
            name: "root".to_string(),
            model: "gpt-5.4".to_string(),
            ..Default::default()
        },
        AgentConfigInfo {
            is_current: true,
            max_iterations: 50,
            num_history_items: 40,
            max_consecutive_tool_calls: 5,
            options: vec!["add-date".to_string(), "redact-secrets".to_string()],
            skills: vec!["debugging".to_string(), "refactor".to_string()],
            ..Default::default()
        },
    );

    assert!(out.contains("● current agent"));
    assert!(out.contains("Limits: max-iter 50 · history 40 · max-tool-calls 5"));
    assert!(out.contains("Options: add-date · redact-secrets"));
    assert!(out.contains("Skills (2): debugging, refactor"));
}

#[test]
fn agent_details_dialog_limits_omits_unset_values() {
    let _guard = styles::test_lock();
    let out = render_agent_details(
        AgentDetails {
            name: "root".to_string(),
            model: "gpt".to_string(),
            ..Default::default()
        },
        AgentConfigInfo {
            num_history_items: 40,
            ..Default::default()
        },
    );
    assert!(out.contains("Limits: history 40"));
    assert!(!out.contains("max-iter"));
    assert!(!out.contains("max-tool-calls"));
}

#[test]
fn agent_details_dialog_context_usage() {
    let _guard = styles::test_lock();
    let agent = AgentDetails {
        name: "root".to_string(),
        provider: "openai".to_string(),
        model: "gpt-5.4".to_string(),
        ..Default::default()
    };

    let with_limit = render_agent_details_usage(
        agent.clone(),
        AgentConfigInfo::default(),
        Some(&Usage {
            context_length: 12_800,
            context_limit: 128_000,
            ..Default::default()
        }),
    );
    assert!(with_limit.contains("Context: 12.8K of 128.0K tokens (10%)"));

    let no_limit = render_agent_details_usage(
        agent.clone(),
        AgentConfigInfo::default(),
        Some(&Usage {
            context_length: 8_200,
            ..Default::default()
        }),
    );
    assert!(no_limit.contains("Context: 8.2K tokens"));
    assert!(!no_limit.contains("%)"));

    let no_usage = render_agent_details_usage(agent.clone(), AgentConfigInfo::default(), None);
    assert!(!no_usage.contains("Context:"));

    let empty_usage =
        render_agent_details_usage(agent, AgentConfigInfo::default(), Some(&Usage::default()));
    assert!(!empty_usage.contains("Context:"));
}

#[test]
fn agent_details_dialog_cost() {
    let _guard = styles::test_lock();
    let agent = AgentDetails {
        name: "root".to_string(),
        provider: "openai".to_string(),
        model: "gpt-5.4".to_string(),
        ..Default::default()
    };

    let cents = render_agent_details_cost(
        agent.clone(),
        AgentConfigInfo::default(),
        None,
        Some(0.1284),
    );
    assert!(cents.contains("Cost: $0.13"));

    let sub_cent = render_agent_details_cost(
        agent.clone(),
        AgentConfigInfo::default(),
        None,
        Some(0.0042),
    );
    assert!(sub_cent.contains("Cost: $0.0042"));

    let zero =
        render_agent_details_cost(agent.clone(), AgentConfigInfo::default(), None, Some(0.0));
    assert!(zero.contains("Cost: $0.00"));

    let no_cost = render_agent_details_cost(agent, AgentConfigInfo::default(), None, None);
    assert!(!no_cost.contains("Cost:"));
}

#[test]
fn inline_list_narrow_width_no_label_duplication() {
    let _guard = styles::test_lock();
    let items = vec!["alpha".to_string(), "beta".to_string(), "gamma".to_string()];

    let narrow = inline_list(10, "Sub-agents", &items);
    assert!(!narrow.is_empty());
    let narrow_out = ansi::strip(&narrow.join("\n"));
    assert_eq!(narrow_out.matches("Sub-agents").count(), 1);

    let wide = inline_list(60, "Sub-agents", &items);
    let wide_out = ansi::strip(&wide.join("\n"));
    assert!(wide_out.contains("Sub-agents (3): alpha, beta, gamma"));
}

#[test]
fn agent_details_dialog_omits_instruction() {
    let _guard = styles::test_lock();
    let out = render_agent_details(
        AgentDetails {
            name: "root".to_string(),
            description: "Routes work to sub-agents".to_string(),
            model: "gpt-5.4".to_string(),
            ..Default::default()
        },
        AgentConfigInfo {
            sub_agents: vec!["coder".to_string()],
            ..Default::default()
        },
    );

    assert!(out.contains("Routes work to sub-agents"));
    assert!(!out.contains("Instruction"));
    assert!(!out.contains("System prompt"));
}

#[test]
fn agent_details_dialog_execution_capabilities() {
    let _guard = styles::test_lock();
    let native = ExecutionCapabilities {
        mode: EXECUTION_MODE_NATIVE.to_string(),
        tool_execution: TOOL_EXECUTION_DOCKER_AGENT.to_string(),
        tool_approval: TOOL_APPROVAL_DOCKER_AGENT_POLICY.to_string(),
        budget_supported: true,
        compaction_supported: true,
        mid_turn_steering_supported: true,
        prompt_hook_context_supported: true,
    };
    let external = ExecutionCapabilities {
        mode: EXECUTION_MODE_HARNESS.to_string(),
        tool_execution: TOOL_EXECUTION_HARNESS_REPORTED.to_string(),
        tool_approval: TOOL_APPROVAL_EXTERNAL.to_string(),
        ..Default::default()
    };

    let out = render_agent_details(
        AgentDetails {
            name: "root".to_string(),
            ..Default::default()
        },
        AgentConfigInfo {
            agent_execution_capabilities: Some(native.clone()),
            ..Default::default()
        },
    );
    assert!(out.contains("Execution: native"));
    assert!(out.contains("Tool execution: docker-agent"));
    assert!(out.contains("Tool approval: docker-agent-policy"));
    assert!(out.contains("Budgets: supported; requires runtime configuration"));
    assert!(out.contains("Mid-turn steering: supported"));

    let out = render_agent_details(
        AgentDetails {
            name: "root".to_string(),
            ..Default::default()
        },
        AgentConfigInfo {
            agent_execution_capabilities: Some(native),
            execution_capabilities: Some(external),
            ..Default::default()
        },
    );
    assert!(out.contains("Execution: harness"));
    assert!(out.contains("Tool execution: harness-reported"));
    assert!(out.contains("Tool approval: external"));
    assert!(out.contains("Budgets: unsupported"));
    assert!(out.contains("Native compaction: unsupported"));
    assert!(out.contains("Prompt-hook context: unsupported"));
    assert!(out.contains("docker-agent does not approve them"));
    assert!(!out.contains("Execution: native"));

    let out = render_agent_details(
        AgentDetails {
            name: "legacy".to_string(),
            model: "codex".to_string(),
            ..Default::default()
        },
        AgentConfigInfo::default(),
    );
    assert!(!out.contains("Execution:"));
    assert!(!out.contains("Budgets:"));
}
