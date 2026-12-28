//! Port of `docker-agent/pkg/tui/service/tabstate/state.go`:
//! thread-safe state shared between a tab and its runtime subscription.

use std::collections::VecDeque;
use std::sync::Mutex;

use ruagent_runtime::runtime::event::Event;
use ruagent_runtime::session::{TitleOrder, TitleSource};

use crate::messages::StreamCancelledMsg;
use crate::tea::{self, Msg};

#[derive(Default)]
struct Inner {
    session_id: String,
    title: String,
    title_order: TitleOrder,
    running: bool,
    needs_attention: bool,
    pending: VecDeque<Msg>,
}

/// Updated by the TUI event loop and read by supervisor snapshots.
/// Safe for concurrent snapshot readers.
pub struct State {
    inner: Mutex<Inner>,
}

impl State {
    pub fn new(session_id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            inner: Mutex::new(Inner {
                session_id: session_id.into(),
                title: title.into(),
                ..Default::default()
            }),
        }
    }

    /// Live conversation ID (not the tab's immutable routing key).
    pub fn session_id(&self) -> String {
        self.inner.lock().unwrap().session_id.clone()
    }

    /// Retires attention belonging to the previous conversation.
    pub fn replace_session(&self, session_id: &str) {
        let mut st = self.inner.lock().unwrap();
        if st.session_id == session_id {
            return;
        }
        st.session_id = session_id.to_string();
        st.title_order = TitleOrder::default();
        st.running = false;
        st.needs_attention = false;
        st.pending.clear();
    }

    /// Returns one consistent `(title, running, needs_attention)` snapshot.
    pub fn snapshot(&self) -> (String, bool, bool) {
        let st = self.inner.lock().unwrap();
        (st.title.clone(), st.running, st.needs_attention)
    }

    pub fn set_title(&self, title: impl Into<String>) {
        self.inner.lock().unwrap().title = title.into();
    }

    pub fn acknowledge(&self) {
        self.inner.lock().unwrap().needs_attention = false;
    }

    /// Restores an already-seen dialog without raising a new attention indicator.
    pub fn prepend(&self, event: Msg) {
        self.inner.lock().unwrap().pending.push_front(event);
    }

    pub fn consume(&self) -> Option<Msg> {
        self.inner.lock().unwrap().pending.pop_front()
    }

    /// Updates status on delivery in the TUI event loop. Returns `(changed, bell)`.
    pub fn apply(&self, msg: &Msg, active: bool) -> (bool, bool) {
        let mut st = self.inner.lock().unwrap();

        if msg.downcast_ref::<StreamCancelledMsg>().is_some() {
            st.running = false;
            retain_detached_elicitations(&mut st);
            return (true, false);
        }

        let Some(ev) = msg.downcast_ref::<Event>() else {
            return (false, false);
        };

        match ev {
            Event::StreamStarted { session_id, .. } => {
                if !is_top_level_stream(&st.session_id, session_id) {
                    return (false, false);
                }
                st.running = true;
                retain_detached_elicitations(&mut st);
            }
            Event::StreamStopped { session_id, .. } => {
                if !is_top_level_stream(&st.session_id, session_id) {
                    return (false, false);
                }
                st.running = false;
                retain_detached_elicitations(&mut st);
            }
            Event::SessionRecovered { session_id, .. } => {
                if !is_top_level_stream(&st.session_id, session_id) {
                    return (false, false);
                }
                st.running = false;
                retain_detached_elicitations(&mut st);
            }
            Event::ElicitationClosed { elicitation_id, .. } => {
                st.pending.retain(|m| {
                    !matches!(
                        m.downcast_ref::<Event>(),
                        Some(Event::ElicitationRequest { elicitation_id: eid, .. }) if eid == elicitation_id
                    )
                });
                st.needs_attention = !st.pending.is_empty() && !active;
            }
            Event::SessionTitle {
                session_id,
                title,
                version,
                source,
                ..
            } => {
                if !is_top_level_stream(&st.session_id, session_id) {
                    return (false, false);
                }
                let src = match source.as_str() {
                    "auto" => TitleSource::Auto,
                    "manual" => TitleSource::Manual,
                    _ => TitleSource::Unset,
                };
                if !st.title_order.accept(title, *version, src) {
                    return (false, false);
                }
                st.title = title.clone();
            }
            Event::ToolCallConfirmation { .. }
            | Event::MaxIterationsReached { .. }
            | Event::ElicitationRequest { .. } => {
                st.pending.push_back(tea::msg(ev.clone()));
                if !active {
                    st.needs_attention = true;
                }
                return (true, !active);
            }
            _ => return (false, false),
        }
        (true, false)
    }

    /// Retires prompts even when reloading the same conversation.
    pub fn clear_attention(&self) {
        let mut st = self.inner.lock().unwrap();
        st.pending.clear();
        st.needs_attention = false;
    }

    /// Applies the same boundary policy to parked and open dialogs.
    pub fn retires_attention(&self, boundary: &Msg, event: &Msg) -> bool {
        let st = self.inner.lock().unwrap();
        if boundary.downcast_ref::<StreamCancelledMsg>().is_some() {
            return !is_detached_elicitation(&st.session_id, event);
        }
        let Some(ev) = boundary.downcast_ref::<Event>() else {
            return false;
        };
        match ev {
            Event::ElicitationClosed { elicitation_id, .. } => {
                matches!(
                    event.downcast_ref::<Event>(),
                    Some(Event::ElicitationRequest { elicitation_id: eid, .. }) if eid == elicitation_id
                )
            }
            Event::StreamStarted { session_id, .. }
            | Event::StreamStopped { session_id, .. } => {
                if !is_top_level_stream(&st.session_id, session_id) {
                    return false;
                }
                !is_detached_elicitation(&st.session_id, event)
            }
            Event::SessionRecovered { session_id, .. } => {
                is_top_level_stream(&st.session_id, session_id)
                    && !is_detached_elicitation(&st.session_id, event)
            }
            _ => false,
        }
    }
}

fn retain_detached_elicitations(st: &mut Inner) {
    let sid = st.session_id.clone();
    st.pending.retain(|m| is_detached_elicitation(&sid, m));
    st.needs_attention = !st.pending.is_empty();
}

fn is_top_level_stream(session_id: &str, event_session_id: &str) -> bool {
    event_session_id.is_empty() || event_session_id == session_id
}

fn is_detached_elicitation(_session_id: &str, _msg: &Msg) -> bool {
    // NOTE: `ruagent_runtime::runtime::event::Event::ElicitationRequest` does
    // not yet carry `session_id` (unlike `ElicitationClosed`), so detached
    // child-session elicitations cannot be distinguished yet.
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::tools::{Tool, ToolCall};
    use ruagent_runtime::runtime::event::AgentContext;

    fn elicitation_req(elicitation_id: &str) -> Event {
        Event::ElicitationRequest {
            ctx: AgentContext::new("worker"),
            message: "request".into(),
            mode: "form".into(),
            schema: None,
            url: String::new(),
            elicitation_id: elicitation_id.into(),
            server_elicitation_id: String::new(),
        }
    }

    fn tool_confirm() -> Event {
        Event::ToolCallConfirmation {
            ctx: AgentContext::new("agent"),
            tool_call: ToolCall::default(),
            tool_definition: Tool::default(),
            metadata: Default::default(),
        }
    }

    #[test]
    fn attention_queue() {
        let state = State::new("tab", "");
        let first = elicitation_req("first");
        let second = elicitation_req("second");
        for ev in [&first, &second] {
            let (changed, bell) = state.apply(&tea::msg(ev.clone()), false);
            assert!(changed);
            assert!(bell);
        }
        assert!(state.snapshot().2);
        state.acknowledge();
        let stashed = elicitation_req("stashed");
        state.prepend(tea::msg(stashed));
        assert!(
            !state.snapshot().2,
            "restashing a seen prompt must not raise attention"
        );
        assert_eq!(
            state.consume().unwrap().downcast_ref::<Event>().unwrap(),
            &elicitation_req("stashed")
        );
        assert_eq!(
            state.consume().unwrap().downcast_ref::<Event>().unwrap(),
            &first
        );
        assert_eq!(
            state.consume().unwrap().downcast_ref::<Event>().unwrap(),
            &second
        );
        assert!(state.consume().is_none());
    }

    #[test]
    fn active_attention_uses_same_queue_without_bell() {
        for ev in [
            tool_confirm(),
            Event::MaxIterationsReached { max_iterations: 5 },
            elicitation_req("req"),
        ] {
            let state = State::new("tab", "");
            let (changed, bell) = state.apply(&tea::msg(ev.clone()), true);
            assert!(changed);
            assert!(!bell);
            assert_eq!(
                state.consume().unwrap().downcast_ref::<Event>().unwrap(),
                &ev
            );
            assert!(!state.snapshot().2);
        }
    }

    #[test]
    fn stream_boundaries() {
        for started in [false, true] {
            for id in ["tab", "", "child"] {
                let state = State::new("tab", "");
                state.apply(&tea::msg(Event::stream_started("tab", "agent")), false);
                let foreground = [
                    tool_confirm(),
                    Event::MaxIterationsReached { max_iterations: 5 },
                    elicitation_req("e1"),
                ];
                for ev in &foreground {
                    state.apply(&tea::msg(ev.clone()), false);
                }
                let boundary = if started {
                    Event::stream_started(id, "agent")
                } else {
                    Event::stream_stopped(id, "agent", "", None)
                };
                let (changed, bell) = state.apply(&tea::msg(boundary), false);
                assert!(!bell);
                let (_, running, attention) = state.snapshot();
                if id == "child" {
                    assert!(!changed);
                    assert!(running);
                    assert!(attention);
                    for ev in &foreground {
                        assert_eq!(
                            state.consume().unwrap().downcast_ref::<Event>().unwrap(),
                            ev
                        );
                    }
                } else {
                    assert!(changed);
                    assert_eq!(started, running);
                    assert!(!attention);
                }
                assert!(state.consume().is_none());
            }
        }
    }

    #[test]
    fn stream_boundary_clears_foreground_attention() {
        for boundary in [
            Event::stream_started("tab", "agent"),
            Event::stream_stopped("tab", "agent", "", None),
        ] {
            let state = State::new("tab", "");
            state.apply(&tea::msg(elicitation_req("e1")), false);
            state.apply(&tea::msg(boundary), false);
            assert!(state.consume().is_none());
            assert!(!state.snapshot().2);
        }
    }

    #[test]
    fn title_and_unrelated_events() {
        let state = State::new("tab", "initial");
        assert_eq!(state.snapshot().0, "initial");
        state.set_title("restored");
        assert_eq!(state.snapshot().0, "restored");
        let (changed, bell) = state.apply(
            &tea::msg(Event::SessionTitle {
                ctx: AgentContext::new(""),
                session_id: String::new(),
                title: "generated".into(),
                version: 0,
                source: String::new(),
            }),
            true,
        );
        assert!(changed);
        assert!(!bell);
        assert_eq!(state.snapshot().0, "generated");

        let (changed, bell) = state.apply(&tea::msg(()), false);
        assert!(!changed);
        assert!(!bell);
    }

    #[test]
    fn replace_session_retains_same_conversation() {
        let state = State::new("conversation", "title");
        let ev = elicitation_req("e1");
        state.apply(
            &tea::msg(Event::stream_started("conversation", "agent")),
            false,
        );
        state.apply(&tea::msg(ev.clone()), false);
        state.replace_session("conversation");
        let (title, running, attention) = state.snapshot();
        assert_eq!(title, "title");
        assert!(running);
        assert!(attention);
        assert_eq!(
            state.consume().unwrap().downcast_ref::<Event>().unwrap(),
            &ev
        );
        state.replace_session("replacement");
        assert_eq!(state.session_id(), "replacement");
        let (_, running, attention) = state.snapshot();
        assert!(!running);
        assert!(!attention);
    }

    #[test]
    fn recovery_retires_foreground_requests() {
        let state = State::new("root", "");
        let req = elicitation_req("req");
        let req_msg = tea::msg(req);
        state.apply(&req_msg, false);
        let rec = tea::msg(Event::SessionRecovered {
            ctx: AgentContext::new(""),
            session_id: "root".into(),
        });
        state.apply(&rec, false);
        assert!(state.consume().is_none());
        assert!(state.retires_attention(&rec, &req_msg));
    }

    #[test]
    fn session_title_supersession() {
        let state = State::new("root", "");
        let (changed, _) = state.apply(
            &tea::msg(Event::SessionTitle {
                ctx: AgentContext::new(""),
                session_id: "root".into(),
                title: "Manual V2".into(),
                version: 2,
                source: "manual".into(),
            }),
            true,
        );
        assert!(changed);

        assert!(
            !state
                .apply(
                    &tea::msg(Event::SessionTitle {
                        ctx: AgentContext::new(""),
                        session_id: "root".into(),
                        title: "Auto V1".into(),
                        version: 1,
                        source: "auto".into(),
                    }),
                    true,
                )
                .0
        );
        assert!(
            !state
                .apply(
                    &tea::msg(Event::SessionTitle {
                        ctx: AgentContext::new(""),
                        session_id: "root".into(),
                        title: "Legacy".into(),
                        version: 0,
                        source: String::new(),
                    }),
                    true,
                )
                .0
        );
        assert!(
            !state
                .apply(
                    &tea::msg(Event::SessionTitle {
                        ctx: AgentContext::new(""),
                        session_id: "child".into(),
                        title: "Child".into(),
                        version: 5,
                        source: "manual".into(),
                    }),
                    true,
                )
                .0
        );
        assert_eq!(state.snapshot().0, "Manual V2");

        state.replace_session("new-root");
        let (changed, _) = state.apply(
            &tea::msg(Event::SessionTitle {
                ctx: AgentContext::new(""),
                session_id: "new-root".into(),
                title: "Fresh Auto V1".into(),
                version: 1,
                source: "auto".into(),
            }),
            true,
        );
        assert!(changed);
        assert_eq!(state.snapshot().0, "Fresh Auto V1");
    }
}
