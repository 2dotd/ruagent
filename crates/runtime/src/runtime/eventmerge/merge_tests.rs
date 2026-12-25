//! Port of docker-agent `pkg/runtime/eventmerge/eventmerge_test.go`.
//!
//! Go builds events as struct literals behind an `any` interface; the Rust
//! port builds the same shapes on the [`Event`] enum. Go's
//! `assert.Same(t, want, got)` (pointer identity) maps to `assert_eq!`:
//! Rust events are value types, and `merge`/`coalesce` move them through
//! unchanged, so structural equality is the observable guarantee.
//!
//! Go's two benchmarks (BenchmarkMergeAgentChoice,
//! BenchmarkMergePartialToolCall) are deferred: the workspace has no
//! `[[bench]]` harness yet. The O(N) `push_str`-per-chunk build they guard
//! is structural in [`merge`].

use super::testutil::{content, no_tool, reasoning_reset, tool_output};
use super::{merge, mergeable};
use crate::runtime::event::{AgentContext, Event};
use ruagent_core::tools::{FunctionCall, ToolCall};

/// Go `TestMergeConcatenatesAgentChoiceContent`.
#[test]
fn merge_concatenates_agent_choice_content() {
    let chunks = ["Hello ", "streaming ", "world", "!"];
    let events: Vec<Event> = chunks
        .iter()
        .map(|c| Event::agent_choice("agent-a", "", c, ""))
        .collect();

    let merged = merge(events);

    assert_eq!(merged.len(), 1);
    assert_eq!(content(&merged[0]), "Hello streaming world!");
}

/// Go `TestMergeKeepsBoundaryBetweenAgents`.
#[test]
fn merge_keeps_boundary_between_agents() {
    let events = vec![
        Event::agent_choice("agent-a", "", "a1", ""),
        Event::agent_choice("agent-a", "", "a2", ""),
        Event::agent_choice("agent-b", "", "b1", ""),
        Event::agent_choice("agent-a", "", "a3", ""),
    ];

    let merged = merge(events);

    assert_eq!(merged.len(), 3);
    assert_eq!(content(&merged[0]), "a1a2");
    assert_eq!(content(&merged[1]), "b1");
    assert_eq!(content(&merged[2]), "a3");
}

/// Go `TestMergeConcatenatesPartialToolCallArguments`.
#[test]
fn merge_concatenates_partial_tool_call_arguments() {
    let def = no_tool();
    let events = vec![
        Event::PartialToolCall {
            ctx: AgentContext::new("root"),
            tool_call: ToolCall {
                id: "call-1".into(),
                provider_id: "native-1".into(),
                function: FunctionCall {
                    arguments: "{\"a\"".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            tool_definition: None,
        },
        Event::PartialToolCall {
            ctx: AgentContext::new("root"),
            tool_call: ToolCall {
                id: "call-1".into(),
                function: FunctionCall {
                    name: "shell".into(),
                    arguments: ":1".into(),
                },
                ..Default::default()
            },
            tool_definition: Some(def.clone()),
        },
        Event::PartialToolCall {
            ctx: AgentContext::new("root"),
            tool_call: ToolCall {
                id: "call-1".into(),
                function: FunctionCall {
                    arguments: "}".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            tool_definition: None,
        },
    ];

    let merged = merge(events);

    assert_eq!(merged.len(), 1);
    let Event::PartialToolCall {
        tool_call,
        tool_definition,
        ..
    } = &merged[0]
    else {
        panic!("expected a partial tool call");
    };
    assert_eq!(tool_call.function.arguments, "{\"a\":1}");
    assert_eq!(tool_call.function.name, "shell");
    assert_eq!(tool_call.provider_id, "native-1");
    // Go's assert.Same(def, got.ToolDefinition).
    assert_eq!(tool_definition.as_ref(), Some(&def));
}

/// Go `TestMergeConcatenatesToolCallOutput`.
#[test]
fn merge_concatenates_tool_call_output() {
    let events = vec![
        tool_output("call-1", no_tool(), "line 1\n", "root"),
        tool_output("call-1", no_tool(), "line 2\n", "root"),
        tool_output("call-2", no_tool(), "other\n", "root"),
    ];

    let merged = merge(events);

    assert_eq!(merged.len(), 2);
    assert_eq!(content(&merged[0]), "line 1\nline 2\n");
    assert_eq!(content(&merged[1]), "other\n");
}

/// Go `TestMergeNeverJoinsAcrossOtherEvents`.
#[test]
fn merge_never_joins_across_other_events() {
    let warning = Event::warning("heads up", "root");
    let lone = Event::agent_choice("root", "s", "c", "");
    let events = vec![
        Event::agent_choice("root", "s", "a", ""),
        Event::agent_choice("root", "s", "b", ""),
        warning.clone(),
        lone.clone(),
        Event::agent_choice_reasoning("root", "s", "r", ""),
    ];

    let merged = merge(events);

    assert_eq!(merged.len(), 4);
    assert_eq!(content(&merged[0]), "ab");
    assert_eq!(merged[1], warning);
    assert_eq!(
        merged[2], lone,
        "a delta with nothing to merge with is passed through as-is"
    );
    assert_eq!(content(&merged[3]), "r");
}

/// Go `TestMergePreservesContentSessions` subtest "text".
#[test]
fn merge_preserves_content_sessions_text() {
    let events = vec![
        Event::agent_choice("root", "child", "child ", ""),
        Event::agent_choice("root", "child", "reply", ""),
        Event::agent_choice("root", "parent", "parent ", ""),
        Event::agent_choice("root", "parent", "reply", ""),
        Event::agent_choice("root", "child", "child again", ""),
        Event::agent_choice("root", "", "legacy ", ""),
        Event::agent_choice("root", "", "reply", ""),
    ];
    let originals = events.clone();

    let merged = merge(events);

    assert_eq!(merged.len(), 4);
    let wants = [
        ("child", "child reply", 0usize),
        ("parent", "parent reply", 2),
        ("child", "child again", 4),
        ("", "legacy reply", 5),
    ];
    for (i, (session_id, want, first)) in wants.into_iter().enumerate() {
        let Event::AgentChoice {
            ctx,
            content,
            session_id: got_sid,
            ..
        } = &merged[i]
        else {
            panic!("expected an agent choice");
        };
        assert_eq!(got_sid, session_id);
        assert_eq!(content, want);
        let Event::AgentChoice { ctx: octx, .. } = &originals[first] else {
            unreachable!()
        };
        assert_eq!(ctx, octx);
    }
}

/// Go `TestMergePreservesContentSessions` subtest "reasoning".
#[test]
fn merge_preserves_content_sessions_reasoning() {
    let events = vec![
        Event::agent_choice_reasoning("root", "child", "child ", ""),
        Event::agent_choice_reasoning("root", "child", "reply", ""),
        Event::agent_choice_reasoning("root", "parent", "parent ", ""),
        Event::agent_choice_reasoning("root", "parent", "reply", ""),
        Event::agent_choice_reasoning("root", "child", "child again", ""),
        Event::agent_choice_reasoning("root", "", "legacy ", ""),
        Event::agent_choice_reasoning("root", "", "reply", ""),
    ];
    let originals = events.clone();

    let merged = merge(events);

    assert_eq!(merged.len(), 4);
    let wants = [
        ("child", "child reply", 0usize),
        ("parent", "parent reply", 2),
        ("child", "child again", 4),
        ("", "legacy reply", 5),
    ];
    for (i, (session_id, want, first)) in wants.into_iter().enumerate() {
        let Event::AgentChoiceReasoning {
            ctx,
            content,
            session_id: got_sid,
            ..
        } = &merged[i]
        else {
            panic!("expected a reasoning delta");
        };
        assert_eq!(got_sid, session_id);
        assert_eq!(content, want);
        let Event::AgentChoiceReasoning { ctx: octx, .. } = &originals[first] else {
            unreachable!()
        };
        assert_eq!(ctx, octx);
    }
}

/// Go `TestMergePreservesMessageIDs` (loops both text and reasoning).
#[test]
fn merge_preserves_message_ids() {
    for reasoning in [false, true] {
        let events = vec![
            make("one", "a", reasoning),
            make("one", "b", reasoning),
            make("two", "c", reasoning),
            make("", "d", reasoning),
        ];
        let merged = merge(events);
        assert_eq!(merged.len(), 3);
        let (message_id, content) = match &merged[0] {
            Event::AgentChoice {
                message_id,
                content,
                ..
            }
            | Event::AgentChoiceReasoning {
                message_id,
                content,
                ..
            } => (message_id, content),
            _ => panic!("expected a content delta"),
        };
        assert_eq!(message_id, "one");
        assert_eq!(content, "ab");
    }
}

fn make(id: &str, text: &str, reasoning: bool) -> Event {
    if reasoning {
        Event::agent_choice_reasoning("root", "session", text, id)
    } else {
        Event::agent_choice("root", "session", text, id)
    }
}

/// Go `TestMergeAcceptsUntypedSlices` proves `Merge[E any]` works on Go's
/// untyped `[]any` event representation. The Rust [`Event`] enum already
/// is that untyped container (module docs), so this pins the same
/// guarantee: non-delta values pass through untouched alongside merged
/// deltas.
#[test]
fn merge_passes_through_non_delta_variants() {
    let warning = Event::warning("x", "root");
    let events = vec![
        Event::agent_choice("root", "s", "a", ""),
        Event::agent_choice("root", "s", "b", ""),
        warning.clone(),
    ];

    let merged = merge(events);

    assert_eq!(merged.len(), 2);
    assert_eq!(content(&merged[0]), "ab");
    assert_eq!(merged[1], warning);
}

/// Go `TestReasoningResetIsOrderingBarrier`.
#[test]
fn reasoning_reset_is_ordering_barrier() {
    let reset = reasoning_reset("root", "s", "m");
    assert!(!mergeable(&reset));
    let events = vec![
        Event::agent_choice_reasoning("root", "s", "old", "m"),
        Event::agent_choice_reasoning("root", "s", " thought", "m"),
        reset.clone(),
        Event::agent_choice_reasoning("root", "s", "new", "m"),
        Event::agent_choice_reasoning("root", "s", " thought", "m"),
    ];

    let got = merge(events);

    assert_eq!(got.len(), 3);
    assert_eq!(content(&got[0]), "old thought");
    assert_eq!(got[1], reset);
    assert_eq!(content(&got[2]), "new thought");
}
