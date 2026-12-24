//! Port of `pkg/hooks/dispatch_test.go`.

use super::helpers::*;
use crate::executor::Executor;
use crate::types::EventType;

/// Go `onlyHooks`: each event mapped to a config that lights up only it.
/// `true` is never executed; Has only checks presence.
fn only_hooks() -> Vec<(EventType, crate::config::Config)> {
    [
        EventType::PRE_TOOL_USE,
        EventType::POST_TOOL_USE,
        EventType::SESSION_START,
        EventType::TURN_START,
        EventType::TURN_END,
        EventType::BEFORE_LLM_CALL,
        EventType::AFTER_LLM_CALL,
        EventType::SESSION_END,
        EventType::ON_USER_INPUT,
        EventType::STOP,
        EventType::NOTIFICATION,
        EventType::ON_ERROR,
        EventType::ON_MAX_ITERATIONS,
        EventType::BEFORE_COMPACTION,
        EventType::AFTER_COMPACTION,
        EventType::TOOL_INPUT_TRANSFORM,
        EventType::TOOL_GUARD,
        EventType::BEFORE_AGENT_RUN,
        EventType::AFTER_AGENT_COMPLETE,
    ]
    .into_iter()
    .map(|ev| {
        let cfg = config_with_flat_hook(&ev, cmd_hook("true"));
        (ev, cfg)
    })
    .collect()
}

#[test]
fn executor_has_is_generic() {
    let table = only_hooks();
    let empty = Executor::new(None, "/tmp", None);
    for (ev, _) in &table {
        assert!(!empty.has(ev), "empty executor must not report Has({ev})");
    }
    for (ev, cfg) in &table {
        let exec = Executor::new(Some(cfg), "/tmp", None);
        for (other, _) in &table {
            if other == ev {
                assert!(exec.has(other), "configuring {ev} must light up Has({other})");
            } else {
                assert!(!exec.has(other), "configuring {ev} must NOT light up Has({other})");
            }
        }
    }
    assert!(!empty.has(&EventType::new("does-not-exist")));
}
