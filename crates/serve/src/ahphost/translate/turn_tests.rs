//! Port of `pkg/ahphost/translate/turn_test.go`.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
use ruagent_runtime::runtime::event::ERROR_CODE_RATE_LIMITED;
use ruagent_runtime::runtime::Event;

use super::Turn;
use crate::ahphost::protocol::server::action_type;
use crate::ahphost::types::StateAction;

fn new_test_turn() -> Turn {
    let start = DateTime::<Utc>::UNIX_EPOCH;
    let clock = Arc::new(Mutex::new(start));
    Turn::new(
        "t1",
        start,
        Arc::new(move || {
            let mut c = clock.lock().unwrap();
            *c += Duration::seconds(1);
            *c
        }),
        false,
    )
}

fn action_types(actions: &[StateAction]) -> Vec<String> {
    actions.iter().map(action_type).collect()
}

fn translate_all(tr: &mut Turn, events: &[Event]) -> Vec<StateAction> {
    events.iter().flat_map(|e| tr.translate(e)).collect()
}

fn shell_call() -> (ToolCall, Tool) {
    let call = ToolCall {
        id: "c1".into(),
        function: FunctionCall {
            name: "shell".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let def = Tool {
        name: "shell".into(),
        ..Default::default()
    };
    (call, def)
}

#[test]
fn translator_splits_parts_by_source() {
    let mut tr = new_test_turn();

    let actions = translate_all(
        &mut tr,
        &[
            Event::agent_choice("root", "s1", "a", ""),
            Event::agent_choice("root", "s1", "b", ""),
            Event::agent_choice("helper", "s2", "c", ""),
            Event::agent_choice("root", "s1", "", ""),
        ],
    );

    assert_eq!(
        vec!["chat/responsePart", "chat/delta", "chat/responsePart"],
        action_types(&actions)
    );
}

#[test]
fn translator_times_reasoning_runs() {
    let mut tr = new_test_turn();

    let actions = translate_all(
        &mut tr,
        &[
            Event::agent_choice_reasoning("root", "s", "hmm", ""),
            Event::agent_choice_reasoning("root", "s", "...", ""),
            Event::agent_choice("root", "s", "answer", ""),
        ],
    );

    assert_eq!(
        vec![
            "chat/responsePart",
            "chat/reasoning",
            "chat/reasoning",
            "chat/responsePart"
        ],
        action_types(&actions)
    );
    let StateAction::ChatReasoning(closing) = &actions[2] else {
        panic!("not a reasoning action: {:?}", actions[2]);
    };
    assert!(closing.content.is_empty());
    let duration = closing.duration.expect("duration set");
    assert!(duration > 0);
}

#[test]
fn translator_denies_calls_refused_while_streaming() {
    let mut tr = new_test_turn();
    let (call, def) = shell_call();

    let actions = translate_all(
        &mut tr,
        &[
            Event::partial_tool_call(call, def.clone(), "root"),
            Event::tool_call_response(
                "c1",
                def.clone(),
                Some(ToolCallResult {
                    output: "blocked".into(),
                    is_error: true,
                    ..Default::default()
                }),
                "blocked",
                "root",
            ),
            Event::tool_call_response(
                "c1",
                def,
                Some(ToolCallResult {
                    output: "again".into(),
                    ..Default::default()
                }),
                "again",
                "root",
            ),
        ],
    );

    assert_eq!(
        vec![
            "chat/toolCallStart",
            "chat/toolCallReady",
            "chat/toolCallConfirmed"
        ],
        action_types(&actions)
    );
    let StateAction::ChatToolCallConfirmed(confirmed) = &actions[2] else {
        panic!("not a confirmation: {:?}", actions[2]);
    };
    assert!(!confirmed.approved);
}

#[test]
fn translator_leaves_confirmed_calls_to_the_client() {
    let mut tr = new_test_turn();
    let (call, def) = shell_call();

    let actions = translate_all(
        &mut tr,
        &[
            Event::tool_call_confirmation(call.clone(), def.clone(), "root"),
            Event::tool_call(call, def, "root"),
        ],
    );

    assert_eq!(
        vec![
            "chat/toolCallStart",
            "chat/activityChanged",
            "chat/toolCallReady",
            "chat/activityChanged"
        ],
        action_types(&actions)
    );
    let StateAction::ChatToolCallReady(ready) = &actions[2] else {
        panic!("not a ready action: {:?}", actions[2]);
    };
    assert!(ready.confirmed.is_none());
    assert_eq!(3, ready.options.len());
}

#[test]
fn translator_finish_complete() {
    assert_eq!(
        vec!["chat/turnComplete"],
        action_types(&new_test_turn().finish(false))
    );
}

#[test]
fn translator_finish_cancelled_wins_over_errors() {
    let mut tr = new_test_turn();
    tr.translate(&Event::error_for_session("", "", "boom"));
    assert_eq!(vec!["chat/turnCancelled"], action_types(&tr.finish(true)));
}

#[test]
fn translator_finish_error() {
    let mut tr = new_test_turn();
    tr.translate(&Event::error_for_session(
        "",
        ERROR_CODE_RATE_LIMITED,
        "slow down",
    ));
    let actions = tr.finish(false);
    assert_eq!(vec!["chat/error"], action_types(&actions));
    let StateAction::ChatError(err) = &actions[0] else {
        panic!("not an error action: {:?}", actions[0]);
    };
    assert_eq!(ERROR_CODE_RATE_LIMITED, err.part.error.error_type);
    assert_eq!("slow down", err.part.error.message);
}
