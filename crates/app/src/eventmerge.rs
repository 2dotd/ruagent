//! Interim port of docker-agent `pkg/runtime/eventmerge/eventmerge.go`.
//!
//! Joins the streaming delta events a runtime emits (one per model token or
//! per tool output write) into fewer, larger deltas. Only consecutive deltas
//! that extend the same message or tool call are joined, so the merged stream
//! carries exactly the same content, in the same order, as the original one.
//!
//! LEDGER: this module belongs in `crates/runtime` (Go owns it under
//! `pkg/runtime/`); it lives here because the runtime crate is frozen for
//! this wave. Coordinator has been pinged to relocate it.
//!
//! Deviation: Go's `Merge` is generic over `tea.Msg`; here it is specialised
//! to [`Event`] (the app bus stamps generations in an envelope outside).

use ruagent_runtime::runtime::Event;

/// Go `eventmerge.Mergeable`: reports whether `event` is a streaming delta
/// that [`merge`] can join with its neighbours.
pub fn mergeable(event: &Event) -> bool {
    matches!(
        event,
        Event::AgentChoice { .. }
            | Event::AgentChoiceReasoning { .. }
            | Event::PartialToolCall { .. }
            | Event::ToolCallOutput { .. }
    )
}

/// Go `eventmerge.Merge`: joins each run of consecutive deltas that extend the
/// same message or tool call into a single event. Any other value passes
/// through unchanged and ends the current run. A delta that has nothing to
/// merge with is returned as-is.
pub fn merge(events: Vec<Event>) -> Vec<Event> {
    if events.len() < 2 {
        return events;
    }
    let mut result = Vec::with_capacity(events.len());
    let mut i = 0;
    while i < events.len() {
        let (merged, consumed) = merge_run(&events[i], &events[i + 1..]);
        result.push(merged);
        i += 1 + consumed;
    }
    result
}

/// Go `mergeRun`: merges `first` with the deltas directly following it;
/// returns the merged event and how many of `rest` it consumed.
fn merge_run(first: &Event, rest: &[Event]) -> (Event, usize) {
    match first {
        Event::AgentChoice { .. } => merge_agent_choice_run(first, rest),
        Event::AgentChoiceReasoning { .. } => merge_agent_choice_reasoning_run(first, rest),
        Event::PartialToolCall { .. } => merge_partial_tool_call_run(first, rest),
        Event::ToolCallOutput { .. } => merge_tool_call_output_run(first, rest),
        _ => (first.clone(), 0),
    }
}

fn merge_agent_choice_run(first: &Event, rest: &[Event]) -> (Event, usize) {
    let Event::AgentChoice {
        ctx,
        content,
        session_id,
        message_id,
        ..
    } = first
    else {
        return (first.clone(), 0);
    };
    let mut n = 0;
    let mut total = content.len();
    for msg in rest {
        let Event::AgentChoice {
            ctx: next_ctx,
            content: next_content,
            session_id: next_sid,
            message_id: next_mid,
            ..
        } = msg
        else {
            break;
        };
        if next_ctx.agent_name != ctx.agent_name || next_sid != session_id || next_mid != message_id {
            break;
        }
        total += next_content.len();
        n += 1;
    }
    if n == 0 {
        return (first.clone(), 0);
    }
    let mut merged = String::with_capacity(total);
    merged.push_str(content);
    for msg in &rest[..n] {
        if let Event::AgentChoice { content: c, .. } = msg {
            merged.push_str(c);
        }
    }
    (
        Event::AgentChoice {
            ctx: ctx.clone(),
            content: merged,
            session_id: session_id.clone(),
            message_id: message_id.clone(),
        },
        n,
    )
}

fn merge_agent_choice_reasoning_run(first: &Event, rest: &[Event]) -> (Event, usize) {
    let Event::AgentChoiceReasoning {
        ctx,
        content,
        session_id,
        message_id,
        ..
    } = first
    else {
        return (first.clone(), 0);
    };
    let mut n = 0;
    let mut total = content.len();
    for msg in rest {
        let Event::AgentChoiceReasoning {
            ctx: next_ctx,
            content: next_content,
            session_id: next_sid,
            message_id: next_mid,
            ..
        } = msg
        else {
            break;
        };
        if next_ctx.agent_name != ctx.agent_name || next_sid != session_id || next_mid != message_id {
            break;
        }
        total += next_content.len();
        n += 1;
    }
    if n == 0 {
        return (first.clone(), 0);
    }
    let mut merged = String::with_capacity(total);
    merged.push_str(content);
    for msg in &rest[..n] {
        if let Event::AgentChoiceReasoning { content: c, .. } = msg {
            merged.push_str(c);
        }
    }
    (
        Event::AgentChoiceReasoning {
            ctx: ctx.clone(),
            content: merged,
            session_id: session_id.clone(),
            message_id: message_id.clone(),
        },
        n,
    )
}

fn merge_tool_call_output_run(first: &Event, rest: &[Event]) -> (Event, usize) {
    let Event::ToolCallOutput {
        ctx,
        tool_call_id,
        tool_definition,
        output,
        ..
    } = first
    else {
        return (first.clone(), 0);
    };
    let mut n = 0;
    let mut total = output.len();
    for msg in rest {
        let Event::ToolCallOutput {
            tool_call_id: next_id,
            output: next_output,
            ..
        } = msg
        else {
            break;
        };
        if next_id != tool_call_id {
            break;
        }
        total += next_output.len();
        n += 1;
    }
    if n == 0 {
        return (first.clone(), 0);
    }
    let mut merged = String::with_capacity(total);
    merged.push_str(output);
    for msg in &rest[..n] {
        if let Event::ToolCallOutput { output: o, .. } = msg {
            merged.push_str(o);
        }
    }
    (
        Event::ToolCallOutput {
            ctx: ctx.clone(),
            tool_call_id: tool_call_id.clone(),
            tool_definition: tool_definition.clone(),
            output: merged,
        },
        n,
    )
}

fn merge_partial_tool_call_run(first: &Event, rest: &[Event]) -> (Event, usize) {
    let Event::PartialToolCall {
        ctx,
        tool_call,
        tool_definition,
        ..
    } = first
    else {
        return (first.clone(), 0);
    };
    let mut n = 0;
    let mut total = tool_call.function.arguments.len();
    for msg in rest {
        let Event::PartialToolCall { tool_call: next, .. } = msg else {
            break;
        };
        if next.id != tool_call.id {
            break;
        }
        total += next.function.arguments.len();
        n += 1;
    }
    if n == 0 {
        return (first.clone(), 0);
    }
    let mut args = String::with_capacity(total);
    args.push_str(&tool_call.function.arguments);
    // The name and definition may only arrive on a later delta (Go cmp.Or).
    let mut name = tool_call.function.name.clone();
    let mut def = tool_definition.clone();
    for msg in &rest[..n] {
        if let Event::PartialToolCall {
            tool_call: next,
            tool_definition: next_def,
            ..
        } = msg
        {
            args.push_str(&next.function.arguments);
            if name.is_empty() {
                name = next.function.name.clone();
            }
            if def.is_none() {
                def = next_def.clone();
            }
        }
    }
    (
        Event::PartialToolCall {
            ctx: ctx.clone(),
            tool_call: ruagent_core::tools::ToolCall {
                id: tool_call.id.clone(),
                kind: tool_call.kind.clone(),
                function: ruagent_core::tools::FunctionCall { name, arguments: args },
                provider_id: tool_call.provider_id.clone(),
            },
            tool_definition: def,
        },
        n,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::tools::{FunctionCall, ToolCall};
    use ruagent_runtime::runtime::event::AgentContext;

    fn choice(agent: &str, sid: &str, mid: &str, content: &str) -> Event {
        Event::AgentChoice {
            ctx: AgentContext::new(agent),
            content: content.into(),
            session_id: sid.into(),
            message_id: mid.into(),
        }
    }

    fn tool_output(id: &str, output: &str) -> Event {
        Event::ToolCallOutput {
            ctx: AgentContext::new("root"),
            tool_call_id: id.into(),
            tool_definition: Default::default(),
            output: output.into(),
        }
    }

    fn partial(id: &str, name: &str, args: &str) -> Event {
        Event::PartialToolCall {
            ctx: AgentContext::new("root"),
            tool_call: ToolCall {
                id: id.into(),
                kind: "function".into(),
                function: FunctionCall {
                    name: name.into(),
                    arguments: args.into(),
                },
                provider_id: String::new(),
            },
            tool_definition: None,
        }
    }

    #[test]
    fn mergeable_flags_only_deltas() {
        assert!(mergeable(&choice("root", "s", "m", "a")));
        assert!(mergeable(&tool_output("c", "1")));
        assert!(mergeable(&partial("c", "f", "{")));
        assert!(!mergeable(&Event::stream_started("s", "root")));
        assert!(!mergeable(&Event::stream_stopped("s", "root", "normal", None)));
    }

    #[test]
    fn merge_joins_same_run_and_breaks_on_identity_change() {
        let events = vec![
            choice("root", "s", "m1", "a"),
            choice("root", "s", "m1", "b"),
            choice("root", "s", "m2", "c"), // different message id
            choice("root", "s", "m1", "d"),
        ];
        let merged = merge(events);
        assert_eq!(merged.len(), 3);
        let Event::AgentChoice { content, .. } = &merged[0] else { panic!() };
        assert_eq!(content, "ab");
        let Event::AgentChoice { content, .. } = &merged[1] else { panic!() };
        assert_eq!(content, "c");
        let Event::AgentChoice { content, .. } = &merged[2] else { panic!() };
        assert_eq!(content, "d");
    }

    #[test]
    fn merge_joins_tool_output_and_partial_calls() {
        let merged = merge(vec![tool_output("c1", "1"), tool_output("c1", "2"), tool_output("c2", "3")]);
        assert_eq!(merged.len(), 2);
        let Event::ToolCallOutput { output, .. } = &merged[0] else { panic!() };
        assert_eq!(output, "12");

        let merged = merge(vec![partial("c", "", "{"), partial("c", "shell", "\"a\"")]);
        assert_eq!(merged.len(), 1);
        let Event::PartialToolCall { tool_call, .. } = &merged[0] else { panic!() };
        // Name and args may only arrive on a later delta.
        assert_eq!(tool_call.function.name, "shell");
        assert_eq!(tool_call.function.arguments, "{\"a\"");
    }

    #[test]
    fn merge_single_event_passes_through() {
        let one = vec![choice("root", "s", "m", "solo")];
        let merged = merge(one.clone());
        assert_eq!(merged.len(), 1);
        assert!(std::ptr::eq(&merged[0], &one[0]) || merged[0].kind() == one[0].kind());
    }
}