//! Per-run shared-state integration from Go `pkg/agui/server.go`.

// Resume and extra-tool-set hooks are retained while the core uses creation,
// validation, warnings and translator attachment.
#![allow(dead_code)]

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_runtime::session::SharedSession;

use crate::agui::jsonpatch::{self, Value};
use crate::agui::state::{
    state_dropped_warning, SharedState, StateToolSet, MAX_STATE_BYTES, STATE_DISABLED_WARNING,
};
use crate::agui::translator::Translator;

#[async_trait]
impl ToolSet for StateToolSet {
    async fn tools(&self, _ctx: &Context) -> ruagent_core::Result<Vec<Tool>> {
        Ok(StateToolSet::tools(self))
    }
}

/// The shared state owned by one live (possibly parked) run.
#[derive(Clone, Default)]
pub struct RunState {
    state: Option<Arc<SharedState>>,
}

impl RunState {
    /// Go `handleRun`'s `newSharedState` branch.
    pub fn new(enabled: bool, value: Value, unset: bool) -> Self {
        Self {
            state: enabled.then(|| SharedState::new(value, unset)),
        }
    }

    pub fn shared(&self) -> Option<Arc<SharedState>> {
        self.state.clone()
    }

    /// The state tools offered only to the thread's own session.
    pub fn tool_set(&self, session: SharedSession) -> Option<StateToolSet> {
        self.state.as_ref().map(|state| StateToolSet {
            state: Arc::clone(state),
            sess: session,
        })
    }

    /// Installs the run's state tools on the thread session. Session forks
    /// deliberately drop `extra_tool_sets`, so sub-agents do not receive
    /// these tools.
    pub fn install_tools(&self, session: &SharedSession) -> bool {
        let Some(tool_set) = self.tool_set(Arc::clone(session)) else {
            return false;
        };
        session.write().unwrap().extra_tool_sets.0 = vec![Arc::new(tool_set)];
        true
    }

    /// Gives the translator the state whose changes it must stream.
    pub fn attach(&self, translator: &mut Translator) {
        if let Some(state) = &self.state {
            translator.set_state(Arc::clone(state));
        }
    }

    /// Go `resumeRun`'s rebase onto the resumed input. The returned warning
    /// is sent only when one or more unstreamed changes no longer apply.
    pub fn reset(&self, value: Value, unset: bool) -> Option<String> {
        let dropped = self.state.as_ref()?.reset(value, unset);
        (dropped > 0).then(|| state_dropped_warning(dropped))
    }
}

/// Refuses an oversized input only when shared state is enabled. A disabled
/// server accepts and ignores any state because AG-UI clients send it by
/// default.
pub fn validate_input_size(enabled: bool, encoded_size: usize) -> Result<(), String> {
    if enabled && encoded_size > MAX_STATE_BYTES as usize {
        return Err(format!(
            "state: the state is larger than {MAX_STATE_BYTES} bytes"
        ));
    }
    Ok(())
}

/// Go `withInput`'s disabled-state warning. `{}` is the client's ordinary
/// default and earns no warning.
pub fn disabled_state_warning(enabled: bool, state: &Value) -> Option<&'static str> {
    (!enabled && !jsonpatch::is_empty(state)).then_some(STATE_DISABLED_WARNING)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, RwLock};

    use pretty_assertions::assert_eq;
    use ruagent_core::tools::Tool;
    use ruagent_runtime::runtime::event::{AgentContext, Event as RuntimeEvent};
    use ruagent_runtime::session::Session;
    use serde_json::Value as JsonValue;

    use super::*;
    use crate::agui::events::Event;
    use crate::agui::jsonpatch::{decode, parse_operations};
    use crate::agui::sse::SseWriter;

    fn value(raw: &str) -> Value {
        decode(raw.as_bytes()).unwrap()
    }

    fn patch(raw: &str) -> Vec<crate::agui::jsonpatch::Operation> {
        parse_operations(&value(raw)).unwrap()
    }

    fn response(id: &str, text: &str) -> RuntimeEvent {
        RuntimeEvent::ToolCallResponse {
            ctx: AgentContext::new("root"),
            tool_call_id: id.into(),
            tool_definition: Tool {
                name: "update_shared_state".into(),
                ..Default::default()
            },
            response: text.into(),
            result: None,
        }
    }

    // Go TestState_UpdateStreamsDeltaBeforeResult, including the SSE half.
    #[test]
    fn update_streams_delta_before_result_as_sse() {
        let run_state = RunState::new(true, value(r#"{"plan":{"steps":[]}}"#), false);
        run_state
            .shared()
            .unwrap()
            .patch(
                "c1",
                patch(r#"[{"op":"add","path":"/plan/steps/-","value":{"title":"Draft","done":false}}]"#),
            )
            .unwrap();
        let mut translator = Translator::new("session", "thread-1", "run-1");
        run_state.attach(&mut translator);
        let events = translator.translate(response("c1", "The shared state was updated."));
        let state_pos = events
            .iter()
            .position(|event| matches!(event, Event::StateDelta(_)))
            .unwrap();
        let result_pos = events
            .iter()
            .position(|event| matches!(event, Event::ToolCallResult(_)))
            .unwrap();
        assert!(state_pos < result_pos);

        let mut wire = Vec::new();
        for event in &events {
            SseWriter::new().write_event(&mut wire, event).unwrap();
            translator.delivered(event);
        }
        let wire = String::from_utf8(wire).unwrap();
        assert!(wire.contains(r#""type":"STATE_DELTA""#), "{wire}");
        assert!(wire.contains(r#""path":"/plan/steps/-""#), "{wire}");
        assert!(wire.contains(r#""title":"Draft""#), "{wire}");
    }

    // Go TestState_SetStreamsSnapshot and TestState_SetNullMeansEmpty, SSE
    // framing included.
    #[test]
    fn set_and_null_stream_snapshots() {
        for (replacement, expected) in [
            (r#"{"b":1,"a":[true,null]}"#, r#"{"b":1,"a":[true,null]}"#),
            ("null", "{}"),
        ] {
            let run_state = RunState::new(true, value(r#"{"old":1}"#), false);
            run_state
                .shared()
                .unwrap()
                .set("c1", value(replacement))
                .unwrap();
            let mut translator = Translator::new("session", "thread-1", "run-1");
            run_state.attach(&mut translator);
            let events = translator.translate(response("c1", "done"));
            let snapshot = events
                .iter()
                .find_map(|event| match event {
                    Event::StateSnapshot(snapshot) => Some(snapshot),
                    _ => None,
                })
                .unwrap();
            assert_eq!(snapshot.snapshot.get(), expected);
            let mut frame = Vec::new();
            SseWriter::new()
                .write_event(
                    &mut frame,
                    events
                        .iter()
                        .find(|event| matches!(event, Event::StateSnapshot(_)))
                        .unwrap(),
                )
                .unwrap();
            assert!(String::from_utf8(frame)
                .unwrap()
                .contains(r#""type":"STATE_SNAPSHOT""#));
        }
    }

    // Go TestState_NumbersAndKeyOrderRoundTrip, raw SSE half.
    #[test]
    fn raw_sse_keeps_number_text_and_key_order() {
        let run_state = RunState::new(
            true,
            value(r#"{"z":1,"big":12345678901234567891,"a":1.50}"#),
            false,
        );
        run_state
            .shared()
            .unwrap()
            .patch(
                "c1",
                patch(r#"[{"op":"add","path":"/c","value":9007199254740993}]"#),
            )
            .unwrap();
        let mut translator = Translator::new("session", "thread", "run");
        run_state.attach(&mut translator);
        let events = translator.translate(response("c1", "done"));
        let delta = events
            .iter()
            .find(|event| matches!(event, Event::StateDelta(_)))
            .unwrap();
        let mut frame = Vec::new();
        SseWriter::new().write_event(&mut frame, delta).unwrap();
        assert!(String::from_utf8(frame)
            .unwrap()
            .contains(r#""value":9007199254740993"#));
        assert_eq!(
            String::from_utf8(run_state.shared().unwrap().shown().0).unwrap(),
            r#"{"z":1,"big":12345678901234567891,"a":1.50,"c":9007199254740993}"#
        );
    }

    // Go TestState_DisabledIgnoresStateWithAWarning and
    // TestState_DisabledAcceptsAnOversizeState.
    #[test]
    fn disabled_state_warns_but_is_not_bounded() {
        assert_eq!(
            disabled_state_warning(false, &value(r#"{"plan":1}"#)),
            Some(STATE_DISABLED_WARNING)
        );
        assert_eq!(disabled_state_warning(false, &value("{}")), None);
        assert!(validate_input_size(false, MAX_STATE_BYTES as usize + 1).is_ok());
        assert_eq!(
            validate_input_size(true, MAX_STATE_BYTES as usize + 1).unwrap_err(),
            "state: the state is larger than 262144 bytes"
        );
    }

    // Go TestState_AbsentOrNullStateIsEmpty's server construction half.
    #[test]
    fn absent_state_uses_empty_unset_baseline() {
        let run_state = RunState::new(true, value("{}"), true);
        let state = run_state.shared().unwrap();
        state
            .patch("c1", patch(r#"[{"op":"add","path":"/a","value":1}]"#))
            .unwrap();
        state
            .patch("c2", patch(r#"[{"op":"add","path":"/b","value":2}]"#))
            .unwrap();
        let changes = state.take(i64::MAX);
        assert!(changes[0].snapshot.is_some());
        assert!(changes[0].delta.is_none());
        assert!(changes[1].delta.is_some());
    }

    // Go TestState_ResumeReplacesTheParkedState and
    // TestState_ResumeWithoutStateStartsFromEmpty.
    #[test]
    fn resume_rebases_pending_changes_and_reports_drops() {
        let run_state = RunState::new(true, value(r#"{"list":[1,2]}"#), false);
        run_state
            .shared()
            .unwrap()
            .patch("c1", patch(r#"[{"op":"remove","path":"/list/1"}]"#))
            .unwrap();
        let warning = run_state.reset(value(r#"{"list":[]}"#), false).unwrap();
        assert_eq!(
            warning,
            "1 shared state change(s) made while the run was paused do not apply to the state of the resume: they were dropped"
        );
        assert_eq!(
            String::from_utf8(run_state.shared().unwrap().shown().0).unwrap(),
            r#"{"list":[]}"#
        );

        assert!(run_state.reset(value("{}"), true).is_none());
        assert_eq!(
            String::from_utf8(run_state.shared().unwrap().shown().0).unwrap(),
            "{}"
        );
    }

    // Go TestState_UpdateStreamsDeltaBeforeResult's stored-history half: the
    // state transform is transient and never appended to the session.
    #[tokio::test]
    async fn state_is_not_stored_in_session_history() {
        let sess = Arc::new(RwLock::new(Session::new()));
        let run_state = RunState::new(true, value(r#"{"plan":1}"#), false);
        assert!(run_state.tool_set(Arc::clone(&sess)).is_some());
        assert!(sess.read().unwrap().get_all_messages().is_empty());
        assert!(run_state.install_tools(&sess));
        assert!(sess.read().unwrap().get_all_messages().is_empty());

        let tool_set = sess.read().unwrap().extra_tool_sets.0[0].clone();
        let tools = tool_set.tools(&Context::background()).await.unwrap();
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            ["set_shared_state", "update_shared_state"]
        );

        let fork = ruagent_runtime::session::branch::fork_session(&sess.read().unwrap(), 0)
            .expect("fork session");
        assert!(
            fork.extra_tool_sets.0.is_empty(),
            "sub-sessions get no state tools"
        );

        let disabled = RunState::new(false, value("{}"), true);
        assert!(!disabled.install_tools(&sess));
    }

    // Go TestState_FailedFlushKeepsTheChange: taking without delivery makes
    // the change replay after a resume; delivery removes it.
    #[test]
    fn failed_delivery_replays_the_change() {
        let run_state = RunState::new(true, value(r#"{"z":0}"#), false);
        let state = run_state.shared().unwrap();
        state
            .patch("c1", patch(r#"[{"op":"add","path":"/a","value":1}]"#))
            .unwrap();
        let mut translator = Translator::new("session", "thread", "run-1");
        run_state.attach(&mut translator);
        let first = translator.interrupt(Vec::new());
        assert!(first
            .iter()
            .any(|event| matches!(event, Event::StateDelta(_))));

        assert!(run_state
            .reset(value(r#"{"z":0,"user":"edit"}"#), false)
            .is_none());
        let mut resumed = Translator::new("session", "thread", "run-2");
        run_state.attach(&mut resumed);
        let replay = resumed.interrupt(Vec::new());
        assert_eq!(
            replay
                .iter()
                .filter(|event| matches!(event, Event::StateDelta(_)))
                .count(),
            1
        );

        for event in &replay {
            resumed.delivered(event);
        }
        assert!(run_state.shared().unwrap().take(i64::MAX).is_empty());
    }

    #[test]
    fn json_wire_is_valid_for_state_events() {
        let run_state = RunState::new(true, value("{}"), true);
        run_state
            .shared()
            .unwrap()
            .set("c1", value(r#"{"a":1}"#))
            .unwrap();
        let mut translator = Translator::new("session", "thread", "run");
        run_state.attach(&mut translator);
        let events = translator.translate(response("c1", "done"));
        for event in events {
            let _: JsonValue = serde_json::to_value(event).unwrap();
        }
    }
}
