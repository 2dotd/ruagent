use super::*;
use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
use ruagent_runtime::runtime::event::Event;

#[test]
fn test_agent_spinner_follows_handoff_and_transfer() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let roster = transfer_roster();
    let mut m = new_agent_panel_sidebar(40, &roster);

    let tool_def = |name: &str| Tool {
        name: name.to_string(),
        ..Default::default()
    };
    let tool_call = |name: &str, agent: &str| -> Event {
        Event::tool_call(
            ToolCall {
                id: name.to_string(),
                function: FunctionCall {
                    name: name.to_string(),
                    ..Default::default()
                },
                ..Default::default()
            },
            tool_def(name),
            agent,
        )
    };
    let tool_response = |name: &str, agent: &str| -> Event {
        Event::tool_call_response(
            name,
            tool_def(name),
            Some(ToolCallResult::success("done")),
            "done",
            agent,
        )
    };
    let agent_info = |session_id: &str, agent: &str, model: &str| -> Event {
        Event::AgentInfo {
            ctx: AgentContext::new(agent),
            session_id: session_id.to_string(),
            model: model.to_string(),
            description: String::new(),
            welcome_message: String::new(),
            context_limit: 0,
        }
    };

    let steps: Vec<(Event, &str)> = vec![
        (agent_info("", "root", "anthropic/opus"), ""),
        (Event::stream_started("root-session", "root"), "root"),
        (agent_info("", "root", "anthropic/opus"), "root"),
        (tool_call("handoff", "root"), "root"),
        (tool_response("handoff", "root"), "root"),
        (Event::toolset_info(1, false, "Scout"), "root"),
        (agent_info("", "Scout", "openai/gpt-5.4-mini"), "root"),
        (agent_info("root-session", "Scout", ""), "Scout"),
        (tool_call("transfer_task", "Scout"), "Scout"),
        (Event::agent_switching(true, "Scout", "Coder"), "Scout"),
        (agent_info("", "Coder", "anthropic/claude-sonnet-4-6"), "Scout"),
        (Event::team_info(roster.clone(), "Coder"), "Scout"),
        (Event::toolset_info(1, false, "Coder"), "Scout"),
        (Event::stream_started("child-session", "Coder"), "Coder"),
        (agent_info("child-session", "Coder", ""), "Coder"),
        (Event::stream_stopped("child-session", "Coder", "", None), ""),
        (
            Event::SubSessionCompleted {
                ctx: AgentContext::new("Scout"),
                parent_session_id: "root-session".to_string(),
                sub_session: Box::new(Session::new()),
            },
            "",
        ),
        (Event::agent_switching(false, "Coder", "Scout"), ""),
        (agent_info("", "Scout", "openai/gpt-5.4-mini"), ""),
        (tool_response("transfer_task", "Scout"), "Scout"),
        (Event::stream_stopped("root-session", "Scout", "", None), ""),
        (agent_info("", "Coder", "anthropic/claude-sonnet-4-6"), ""),
    ];

    for (i, (ev, owner)) in steps.into_iter().enumerate() {
        m.session_state.set_current_agent_name(ev.agent_name());
        m.update(Box::new(ev));
        assert_eq!(!owner.is_empty(), m.spinner_active, "step {i}");
        for agent in &roster {
            let (line, _) = agent_lines(&mut m, &agent.name);
            assert_eq!(
                agent.name == owner,
                line.starts_with(m.spinner.raw_frame()),
                "step {i}, {} roster line {line:?}",
                agent.name
            );
        }
    }
}
