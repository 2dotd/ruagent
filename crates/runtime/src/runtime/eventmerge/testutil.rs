//! Test helpers shared by the merge and coalesce ports.

use crate::runtime::event::{AgentContext, Event};
use ruagent_core::tools::Tool;

/// Go `noTool = tools.Tool{Name: "shell"}` (coalesce_test.go).
pub fn no_tool() -> Tool {
    Tool {
        name: "shell".into(),
        ..Default::default()
    }
}

/// Go `runtime.ToolCallOutput(id, def, output, agent)`: no such
/// constructor was ported into event.rs (it is frozen), so the variant is
/// built directly here and in the tests.
pub fn tool_output(tool_call_id: &str, def: Tool, output: &str, agent: &str) -> Event {
    Event::ToolCallOutput {
        ctx: AgentContext::new(agent),
        tool_call_id: tool_call_id.into(),
        tool_definition: def,
        output: output.into(),
    }
}

/// Go `AgentChoiceReasoningReset(agent, sessionID, messageID)`: likewise
/// built directly.
pub fn reasoning_reset(agent: &str, session_id: &str, message_id: &str) -> Event {
    Event::AgentChoiceReasoningReset {
        ctx: AgentContext::new(agent),
        session_id: session_id.into(),
        message_id: message_id.into(),
    }
}

/// The content bytes of a delta (Go reads `.Content` / `.Output` /
/// `.Function.Arguments` per variant).
pub fn content(event: &Event) -> &str {
    match event {
        Event::AgentChoice { content, .. } | Event::AgentChoiceReasoning { content, .. } => content,
        Event::ToolCallOutput { output, .. } => output,
        Event::PartialToolCall { tool_call, .. } => &tool_call.function.arguments,
        other => panic!("not a delta: {}", other.kind()),
    }
}
