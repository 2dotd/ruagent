//! Port of `docker-agent/pkg/tui/program_status.go`: OSC 7501 program status
//! aggregated over every tab.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_runtime::runtime::event::Event;
use ruagent_support::programstatus::{self, SessionEvent, Status};

use crate::page::chat::{with_run_lifecycle, PageOption};
use crate::service::tabstate;
use crate::tea::{self, Cmd, KeyPressMsg, MouseClickMsg, Msg, PasteMsg, UnknownOscMsg};

use super::model::AppModel;

/// Go `programStatusTimeoutMsg`.
pub(crate) struct ProgramStatusTimeoutMsg;

/// Maps runtime events onto the subset `programstatus.Session` consumes.
pub(crate) fn to_session_event(ev: &Event) -> Option<SessionEvent> {
    match ev {
        Event::StreamStarted { session_id, .. } => Some(SessionEvent::StreamStarted {
            session_id: session_id.clone(),
        }),
        Event::StreamStopped {
            session_id, reason, ..
        } => Some(SessionEvent::StreamStopped {
            session_id: session_id.clone(),
            reason: reason.clone(),
        }),
        Event::SessionRecovered { session_id, .. } => Some(SessionEvent::SessionRecovered {
            session_id: session_id.clone(),
        }),
        Event::Error {
            session_id, error, ..
        } => Some(SessionEvent::Error {
            session_id: session_id.clone(),
            error: error.clone(),
        }),
        Event::ElicitationClosed { elicitation_id, .. } => Some(SessionEvent::ElicitationClosed {
            elicitation_id: elicitation_id.clone(),
        }),
        Event::ToolCallConfirmation { tool_call, .. } => Some(SessionEvent::ToolCallConfirmation {
            tool_call_id: tool_call.id.clone(),
        }),
        Event::MaxIterationsReached { .. } => Some(SessionEvent::MaxIterationsReached),
        Event::ElicitationRequest { elicitation_id, .. } => {
            Some(SessionEvent::ElicitationRequest {
                session_id: String::new(),
                elicitation_id: elicitation_id.clone(),
                meta: Default::default(),
            })
        }
        Event::ToolCall { tool_call, .. } => Some(SessionEvent::ToolCall {
            tool_call_id: tool_call.id.clone(),
        }),
        Event::SessionCompaction {
            session_id,
            status,
            outcome,
            ..
        } => Some(SessionEvent::SessionCompaction {
            session_id: session_id.clone(),
            status: status.clone(),
            outcome: outcome.clone(),
        }),
        _ => None,
    }
}

impl AppModel {
    fn program_status_statuses(&self, done_only: bool) -> Vec<Status> {
        let mut ids: Vec<&String> = self.tabs.keys().collect();
        ids.sort();
        ids.into_iter()
            .filter_map(|id| self.tabs.get(id))
            .map(|tab| tab.program_status.lock().unwrap().status())
            .filter(|s| !done_only || s.state == "done" || s.state == "error")
            .collect()
    }

    fn raw_program_status(&self) -> Cmd {
        let Some(reporter) = &self.program_status else {
            return Cmd::none();
        };
        let encoded = reporter.lock().unwrap().encode();
        if encoded.is_empty() {
            return Cmd::none();
        }
        tea::raw(encoded)
    }

    /// Go `refreshProgramStatus`.
    pub(crate) fn refresh_program_status(&mut self) -> Cmd {
        if self.program_status.is_none()
            || self.program_status_closing
            || self.program_status_probe
            || self.program_status_unsupported
        {
            return Cmd::none();
        }
        let aggregate = programstatus::aggregate(&self.program_status_statuses(false));
        let changed = self
            .program_status
            .as_ref()
            .is_some_and(|r| r.lock().unwrap().set(aggregate));
        if !changed {
            return Cmd::none();
        }
        self.raw_program_status()
    }

    /// Go `acknowledgeProgramStatus`.
    pub(crate) fn acknowledge_program_status(&mut self, msg: &Msg) {
        if self.program_status.is_none() {
            return;
        }
        if msg.is::<KeyPressMsg>() || msg.is::<PasteMsg>() || msg.is::<MouseClickMsg>() {
            if let Some(tab) = self.tabs.get(&self.active_tab_id) {
                tab.program_status.lock().unwrap().acknowledge();
            }
        }
    }

    /// Go `retireProgramStatus`: keeps only completed results on exit.
    pub(crate) fn retire_program_status(&mut self) -> Cmd {
        if self.program_status.is_none()
            || self.program_status_probe
            || self.program_status_unsupported
        {
            return Cmd::none();
        }
        self.program_status_closing = true;
        let aggregate = programstatus::aggregate(&self.program_status_statuses(true));
        if let Some(r) = &self.program_status {
            r.lock().unwrap().set(aggregate);
        }
        self.raw_program_status()
    }

    /// Go `programStatusProbeCmd`: other startup queries also use DA1, so
    /// only our OSC reply proves support.
    pub(crate) fn program_status_probe_cmd(&self) -> Cmd {
        if !self.program_status_probe {
            return Cmd::none();
        }
        tea::sequence(vec![
            tea::raw("\x1b]7501;?\x1b\\"),
            tea::tick(Duration::from_millis(200), |_| {
                tea::msg(ProgramStatusTimeoutMsg)
            }),
        ])
    }

    /// Go `handleProgramStatusReply`.
    pub(crate) fn handle_program_status_reply(&mut self, msg: &Msg) -> bool {
        if msg.is::<ProgramStatusTimeoutMsg>() {
            if self.program_status_probe {
                self.program_status_probe = false;
                self.program_status_unsupported = true;
            }
            return true;
        }
        if let Some(UnknownOscMsg(ev)) = msg.downcast_ref::<UnknownOscMsg>() {
            if !self.program_status_probe {
                return false;
            }
            let body = ev.strip_suffix("\x1b\\").unwrap_or(ev);
            let body = body.strip_suffix('\x07').unwrap_or(body);
            if body.starts_with("\x1b]7501;?") {
                self.program_status_probe = false;
                return true;
            }
        }
        false
    }

    /// Go `runLifecycleOption`.
    pub(crate) fn run_lifecycle_option(
        &self,
        status: Arc<Mutex<programstatus::Session>>,
        state: Option<Arc<tabstate::State>>,
    ) -> PageOption {
        let enabled = self.program_status.is_some();
        let sid = {
            let state = state.clone();
            move || state.as_ref().map(|s| s.session_id()).unwrap_or_default()
        };
        let (s1, s2, s3) = (Arc::clone(&status), Arc::clone(&status), status);
        let (id1, id2, id3) = (sid.clone(), sid.clone(), sid);
        with_run_lifecycle(
            Some(Arc::new(move || {
                if enabled {
                    s1.lock().unwrap().start(&id1());
                }
            })),
            Some(Arc::new(move || {
                if enabled {
                    s2.lock().unwrap().cancel(&id2());
                }
            })),
            Some(Arc::new(move |reason: &str| {
                if enabled {
                    s3.lock().unwrap().finish_setup(&id3(), reason);
                }
            })),
        )
    }
}
