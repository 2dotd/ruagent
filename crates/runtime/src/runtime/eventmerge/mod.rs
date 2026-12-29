//! Port of docker-agent `pkg/runtime/eventmerge`: joins the streaming delta
//! events a runtime emits (one per model token or per tool output write)
//! into fewer, larger deltas.
//!
//! Only consecutive deltas that extend the same message or tool call are
//! joined, so the merged stream carries exactly the same content, in the
//! same order, as the original one. Consumers that concatenate deltas see
//! no difference other than the chunk boundaries.
//!
//! Go's `Merge[E any]` is generic because Go events are an untyped `any`
//! interface; the Rust [`Event`] enum already is that untyped container, so
//! [`merge`]/[`mergeable`] are concrete on it. Non-delta variants pass
//! through unchanged — the guarantee Go's `TestMergeAcceptsUntypedSlices`
//! pins with a `[]any` slice.

use super::event::Event;

mod coalesce;

pub use coalesce::{DEFAULT_WINDOW, coalesce};

#[cfg(test)]
mod coalesce_tests;
#[cfg(test)]
mod merge_tests;
#[cfg(test)]
mod testutil;

/// Go `Mergeable`: reports whether `event` is a streaming delta that
/// [`merge`] can join with its neighbours.
pub fn mergeable(event: &Event) -> bool {
    matches!(
        event,
        Event::AgentChoice { .. }
            | Event::AgentChoiceReasoning { .. }
            | Event::PartialToolCall { .. }
            | Event::ToolCallOutput { .. }
    )
}

/// Go `Merge`: joins each run of consecutive deltas that extend the same
/// message or tool call into a single event. Any other value passes through
/// unchanged and ends the current run.
///
/// Each run is built with a single [`String`] (`push_str` per chunk), so
/// merging N chunks costs O(N) rather than the O(N^2) of repeated string
/// concatenation (Go's `strings.Builder`).
pub fn merge(events: Vec<Event>) -> Vec<Event> {
    if events.len() < 2 {
        return events;
    }

    let mut result = Vec::with_capacity(events.len());
    let mut iter = events.into_iter();
    // Go peeks `rest[0]` without consuming it; the iterator has no peek
    // with push-back, so the run terminator is held across loop iterations.
    let mut pushback: Option<Event> = None;
    loop {
        let first = match pushback.take() {
            Some(e) => e,
            None => match iter.next() {
                Some(e) => e,
                None => break,
            },
        };
        let (merged, tail) = merge_run(first, &mut iter);
        result.push(merged);
        pushback = tail;
    }
    result
}

/// Go `mergeRun`: merges `first` with the deltas directly following it.
/// Returns the merged event and the event that ended the run (pushed back
/// into the stream by the caller).
fn merge_run(first: Event, rest: &mut impl Iterator<Item = Event>) -> (Event, Option<Event>) {
    match first {
        Event::AgentChoice { .. } => merge_agent_choice_run(first, rest),
        Event::AgentChoiceReasoning { .. } => merge_agent_choice_reasoning_run(first, rest),
        Event::PartialToolCall { .. } => merge_partial_tool_call_run(first, rest),
        Event::ToolCallOutput { .. } => merge_tool_call_output_run(first, rest),
        other => (other, None),
    }
}

/// Go `mergeAgentChoiceRun`: the run key is (AgentName, SessionID,
/// MessageID); the merged event keeps the first delta's context.
fn merge_agent_choice_run(
    first: Event,
    rest: &mut impl Iterator<Item = Event>,
) -> (Event, Option<Event>) {
    let Event::AgentChoice {
        ctx,
        content,
        session_id,
        message_id,
    } = first
    else {
        unreachable!("dispatched on variant")
    };
    let mut merged = content;
    let mut tail = None;
    for next in rest.by_ref() {
        match next {
            Event::AgentChoice {
                ctx: nctx,
                content,
                session_id: nsid,
                message_id: nmid,
            } if nctx.agent_name == ctx.agent_name && nsid == session_id && nmid == message_id => {
                merged.push_str(&content);
            }
            other => {
                tail = Some(other);
                break;
            }
        }
    }
    (
        Event::AgentChoice {
            ctx,
            content: merged,
            session_id,
            message_id,
        },
        tail,
    )
}

/// Go `mergeAgentChoiceReasoningRun`: same run key as the text deltas.
fn merge_agent_choice_reasoning_run(
    first: Event,
    rest: &mut impl Iterator<Item = Event>,
) -> (Event, Option<Event>) {
    let Event::AgentChoiceReasoning {
        ctx,
        content,
        session_id,
        message_id,
    } = first
    else {
        unreachable!("dispatched on variant")
    };
    let mut merged = content;
    let mut tail = None;
    for next in rest.by_ref() {
        match next {
            Event::AgentChoiceReasoning {
                ctx: nctx,
                content,
                session_id: nsid,
                message_id: nmid,
            } if nctx.agent_name == ctx.agent_name && nsid == session_id && nmid == message_id => {
                merged.push_str(&content);
            }
            other => {
                tail = Some(other);
                break;
            }
        }
    }
    (
        Event::AgentChoiceReasoning {
            ctx,
            content: merged,
            session_id,
            message_id,
        },
        tail,
    )
}

/// Go `mergeToolCallOutputRun`: the run key is the ToolCallID alone; the
/// merged event keeps the first delta's tool definition and context.
fn merge_tool_call_output_run(
    first: Event,
    rest: &mut impl Iterator<Item = Event>,
) -> (Event, Option<Event>) {
    let Event::ToolCallOutput {
        ctx,
        tool_call_id,
        tool_definition,
        output,
    } = first
    else {
        unreachable!("dispatched on variant")
    };
    let mut merged = output;
    let mut tail = None;
    for next in rest.by_ref() {
        match next {
            Event::ToolCallOutput {
                tool_call_id: ntid,
                output,
                ..
            } if ntid == tool_call_id => {
                merged.push_str(&output);
            }
            other => {
                tail = Some(other);
                break;
            }
        }
    }
    (
        Event::ToolCallOutput {
            ctx,
            tool_call_id,
            tool_definition,
            output: merged,
        },
        tail,
    )
}

/// Go `mergePartialToolCallRun`: the run key is the ToolCall ID; arguments
/// concatenate, while name and definition may only arrive on a later delta
/// (Go's `cmp.Or` chain keeps the first non-empty value).
fn merge_partial_tool_call_run(
    first: Event,
    rest: &mut impl Iterator<Item = Event>,
) -> (Event, Option<Event>) {
    let Event::PartialToolCall {
        ctx,
        mut tool_call,
        mut tool_definition,
    } = first
    else {
        unreachable!("dispatched on variant")
    };
    let mut merged = std::mem::take(&mut tool_call.function.arguments);
    let mut tail = None;
    for next in rest.by_ref() {
        match next {
            Event::PartialToolCall {
                tool_call: ntc,
                tool_definition: ndef,
                ..
            } if ntc.id == tool_call.id => {
                if tool_call.function.name.is_empty() {
                    tool_call.function.name = ntc.function.name;
                }
                if tool_definition.is_none() {
                    tool_definition = ndef;
                }
                merged.push_str(&ntc.function.arguments);
            }
            other => {
                tail = Some(other);
                break;
            }
        }
    }
    tool_call.function.arguments = merged;
    (
        Event::PartialToolCall {
            ctx,
            tool_call,
            tool_definition,
        },
        tail,
    )
}

/// Go `deltaSize`: the number of content bytes a delta carries.
fn delta_size(event: &Event) -> usize {
    match event {
        Event::AgentChoice { content, .. } | Event::AgentChoiceReasoning { content, .. } => {
            content.len()
        }
        Event::PartialToolCall { tool_call, .. } => tool_call.function.arguments.len(),
        Event::ToolCallOutput { output, .. } => output.len(),
        _ => 0,
    }
}
