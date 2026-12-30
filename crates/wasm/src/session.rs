//! Port of `session.go` `chatSession`, `handle.go` `answer` and `main.go`
//! `runCompatChat`: one browser conversation's turn lifecycle
//! (send/abort/restart/close), pending tool confirmations and the
//! `{message, usage}` result, over a [`Backend`] (Go: `*embeddedchat.Session`).
//!
//! Like Go's, it is JS-agnostic; it uses only `std` + `serde_json`, so it
//! builds for wasm32 with features off. Deviation: the browser is single
//! threaded, so a turn runs synchronously over the backend's event iterator
//! and abort is a flag checked per event (Go cancels a context and joins the
//! turn's goroutine).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use crate::events::{Input, Projector};

/// Go `embeddedchat.ErrRunActive`.
pub const ERR_RUN_ACTIVE: &str = "embeddedchat: a run is already active";
/// Go `embeddedchat.ErrClosed`.
pub const ERR_CLOSED: &str = "embeddedchat: session is closed";
/// Go `errAborted`.
pub const ERR_ABORTED: &str = "chat aborted";
/// Go `errRestarting`.
pub const ERR_RESTARTING: &str = "session is restarting";
/// Go `errNoConfirmation`.
pub const ERR_NO_CONFIRMATION: &str = "no tool confirmation is pending";

/// Go `runtime.ResumeRequest` verbs the page can choose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resume {
    Approve,
    ApproveTool(String),
    ApproveBalanced,
    ApproveAutonomous,
    Reject(String),
}

/// Go `resumeRequest`.
pub fn resume_request(decision: &str, tool_name: &str, reason: &str) -> Result<Resume, String> {
    match decision {
        "approve" => Ok(Resume::Approve),
        "approve_tool" if tool_name.is_empty() => Err("approve_tool requires toolName".into()),
        "approve_tool" => Ok(Resume::ApproveTool(tool_name.into())),
        "approve_balanced" => Ok(Resume::ApproveBalanced),
        "approve_autonomous" => Ok(Resume::ApproveAutonomous),
        "reject" => Ok(Resume::Reject(reason.into())),
        _ => Err(format!(
            "unknown decision {decision:?} (approve, approve_tool, approve_balanced, approve_autonomous, reject)"
        )),
    }
}

/// Answers to a running turn (Go `Confirm` / `RespondToElicitation`, safe
/// to call while `Send`'s events are being drained).
pub trait Responder {
    fn confirm(&self, req: Resume) -> Result<(), String>;
    fn respond_to_elicitation(
        &self,
        id: &str,
        action: &str,
        content: Option<Map<String, Value>>,
    ) -> Result<(), String>;
    /// Go `turn.cancel`: cuts the running turn short in the backend. The
    /// default does nothing: the session also stops delivering events.
    fn abort(&self) {}
}

/// What the session drives (Go `*embeddedchat.Session`).
pub trait Backend {
    /// Starts a run; the iterator yields its events until the run ends.
    fn send(&mut self, prompt: &str) -> Result<Box<dyn Iterator<Item = Input> + '_>, String>;
    fn responder(&self) -> Arc<dyn Responder>;
    /// Go `Conversation().GetLastAssistantMessageContent()`.
    fn last_assistant_content(&self) -> String;
    fn restart(&mut self) -> Result<(), String>;
    fn close(&mut self) -> Result<(), String>;
}

#[derive(Default)]
struct State {
    active: bool,
    restarting: bool,
    closed: bool,
    /// The tool call whose `tool_confirmation` awaits `confirm()`.
    pending: String,
}

/// What JS callbacks use while a turn runs (Go: the page calling
/// `session.abort()` / `confirm()` / `respondToElicitation()`).
#[derive(Clone)]
pub struct Handle {
    state: Arc<Mutex<State>>,
    abort: Arc<AtomicBool>,
    responder: Arc<dyn Responder>,
}

impl Handle {
    /// Go `abort`: cuts the running turn short; the session stays usable.
    pub fn abort(&self) {
        if self.state.lock().unwrap().active {
            self.abort.store(true, Ordering::SeqCst);
            self.responder.abort();
        }
    }

    pub fn pending(&self) -> String {
        self.state.lock().unwrap().pending.clone()
    }

    /// Go `confirm`: fails when nothing is pending (the runtime would drop it).
    pub fn confirm(&self, decision: &str, tool_name: &str, reason: &str) -> Result<(), String> {
        let req = resume_request(decision, tool_name, reason)?;
        {
            let mut s = self.state.lock().unwrap();
            if s.pending.is_empty() {
                return Err(ERR_NO_CONFIRMATION.into());
            }
            s.pending.clear();
        }
        self.responder.confirm(req)
    }

    /// Go `respondToElicitation`.
    pub fn respond_to_elicitation(
        &self,
        id: &str,
        action: &str,
        content: Option<Map<String, Value>>,
    ) -> Result<(), String> {
        if !matches!(action, "accept" | "decline" | "cancel") {
            return Err(format!(
                "unknown elicitation action {action:?} (accept, decline, cancel)"
            ));
        }
        self.responder.respond_to_elicitation(id, action, content)
    }

    /// Go `answer`: applies the page's reply to a `tool_confirmation` or
    /// `elicitation` event, falling back to reject/decline when it fails.
    pub fn answer(&self, event: &Value, reply: &Value) {
        match event["type"].as_str().unwrap_or_default() {
            "tool_confirmation" => {
                let d = crate::answers::parse_decision(reply);
                if let Err(e) = self.confirm(&d.decision, &d.tool_name, &d.reason) {
                    let _ = self.confirm("reject", "", &e);
                }
            }
            "elicitation" => {
                let id = event["id"].as_str().unwrap_or_default().to_string();
                let a = crate::answers::parse_elicitation_answer(reply);
                if self
                    .respond_to_elicitation(&id, &a.action, a.content)
                    .is_err()
                {
                    let _ = self.respond_to_elicitation(&id, "decline", None);
                }
            }
            _ => {}
        }
    }

    /// Go `trackConfirmation`: keyed by call ID, because an auto-approved
    /// parallel call can finish while another awaits confirmation.
    fn track_confirmation(&self, event: &Value) {
        let mut s = self.state.lock().unwrap();
        let id = event["id"].as_str().unwrap_or_default();
        match event["type"].as_str().unwrap_or_default() {
            "tool_confirmation" => s.pending = id.into(),
            "tool_call" | "tool_result" | "tool_blocked" if s.pending == id => s.pending.clear(),
            "finish" | "error" => s.pending.clear(),
            _ => {}
        }
    }

    fn aborted(&self) -> bool {
        self.abort.load(Ordering::SeqCst)
    }
}

/// Go `chatSession`.
pub struct ChatSession<B: Backend> {
    backend: B,
    handle: Handle,
    projector: Projector,
}

impl<B: Backend> ChatSession<B> {
    pub fn new(backend: B) -> Self {
        let handle = Handle {
            state: Arc::default(),
            abort: Arc::default(),
            responder: backend.responder(),
        };
        Self {
            backend,
            handle,
            projector: Projector::default(),
        }
    }

    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }

    pub fn pending(&self) -> String {
        self.handle.pending()
    }

    pub fn confirm(&self, decision: &str, tool_name: &str, reason: &str) -> Result<(), String> {
        self.handle.confirm(decision, tool_name, reason)
    }

    pub fn respond_to_elicitation(
        &self,
        id: &str,
        action: &str,
        content: Option<Map<String, Value>>,
    ) -> Result<(), String> {
        self.handle.respond_to_elicitation(id, action, content)
    }

    /// Go `start`: reserves the turn so an abort right after is not lost.
    fn start(&self) -> Result<(), String> {
        let mut s = self.handle.state.lock().unwrap();
        if s.closed {
            return Err(ERR_CLOSED.into());
        }
        if s.restarting {
            return Err(ERR_RESTARTING.into());
        }
        if s.active {
            return Err(ERR_RUN_ACTIVE.into());
        }
        s.active = true;
        self.handle.abort.store(false, Ordering::SeqCst);
        Ok(())
    }

    /// Go `send`: runs one turn, emitting every projected event, and returns
    /// `{message, usage?}`. Usage is summed from the per-call usage events.
    pub fn send(&mut self, prompt: &str, emit: impl FnMut(&Value)) -> Result<Value, String> {
        self.start()?;
        self.run_reserved(prompt, emit)
    }

    /// Go `start` on its own, so the JS handle can reserve the turn before
    /// handing back the promise that runs it ([`Self::run_reserved`]).
    pub fn reserve(&self) -> Result<(), String> {
        self.start()
    }

    /// Go `run`: the turn [`Self::reserve`] booked.
    pub fn run_reserved(
        &mut self,
        prompt: &str,
        mut emit: impl FnMut(&Value),
    ) -> Result<Value, String> {
        let result = self.run(prompt, &mut emit);
        let mut s = self.handle.state.lock().unwrap();
        s.active = false;
        s.pending.clear();
        result
    }

    fn run(&mut self, prompt: &str, emit: &mut dyn FnMut(&Value)) -> Result<Value, String> {
        // Aborted before it ran: the prompt never joins the conversation.
        if self.handle.aborted() {
            return Err(ERR_ABORTED.into());
        }
        let handle = self.handle.clone();
        let projector = &mut self.projector;
        let (mut input, mut output) = (0i64, 0i64);
        let mut run_err = None;
        for ev in self.backend.send(prompt)? {
            match &ev {
                Input::Error(e) => run_err = Some(e.clone()),
                Input::Runtime(e) if e["type"] == "token_usage" => {
                    input += e["usage"]["last_message"]["input_tokens"]
                        .as_i64()
                        .unwrap_or_default();
                    output += e["usage"]["last_message"]["output_tokens"]
                        .as_i64()
                        .unwrap_or_default();
                }
                _ => {}
            }
            if handle.aborted() {
                continue;
            }
            for projected in projector.project(&ev) {
                handle.track_confirmation(&projected);
                emit(&projected);
            }
        }
        if handle.aborted() {
            return Err(ERR_ABORTED.into());
        }
        if let Some(e) = run_err {
            return Err(e);
        }
        let mut result = json!({"message": {"role": "assistant", "content": self.backend.last_assistant_content()}});
        if input > 0 || output > 0 {
            result["usage"] = json!({"input_tokens": input, "output_tokens": output});
        }
        Ok(result)
    }

    /// Go `restart`: a fresh conversation; sends are refused meanwhile.
    pub fn restart(&mut self) -> Result<(), String> {
        {
            let mut s = self.handle.state.lock().unwrap();
            if s.closed {
                return Err(ERR_CLOSED.into());
            }
            if s.restarting {
                return Err(ERR_RESTARTING.into());
            }
            s.restarting = true;
        }
        self.handle.abort();
        let err = self.backend.restart();
        self.projector = Projector::default();
        let mut s = self.handle.state.lock().unwrap();
        s.pending.clear();
        s.restarting = false;
        err
    }

    /// Go `close`: idempotent; aborts the turn and releases the backend.
    pub fn close(&mut self) -> Result<(), String> {
        {
            let mut s = self.handle.state.lock().unwrap();
            if s.closed {
                return Ok(());
            }
            s.closed = true;
        }
        self.handle.abort();
        self.backend.close()
    }
}

/// Go `runCompatChat` minus opening the session: one turn where
/// confirmation and elicitation events wait for the page's reply
/// (`on_event`'s return value) and every other event is a notification;
/// the session is closed afterwards.
pub fn compat_chat<B: Backend>(
    mut session: ChatSession<B>,
    prompt: &str,
    mut on_event: impl FnMut(&Value) -> Value,
) -> Result<Value, String> {
    let handle = session.handle();
    let result = session.send(prompt, |event| {
        match event["type"].as_str().unwrap_or_default() {
            "tool_confirmation" | "elicitation" => {
                let reply = on_event(event);
                handle.answer(event, &reply);
            }
            _ => {
                on_event(event);
            }
        }
    });
    let _ = session.close();
    result
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
