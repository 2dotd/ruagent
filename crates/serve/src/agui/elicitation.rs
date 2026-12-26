//! Port of Go `pkg/agui/elicitation.go`: the elicitation half of a run's
//! interrupts. A tool that asks the user something raises a runtime
//! elicitation request; the server either queues it (and parks the run on an
//! `input_required` interrupt the client answers) or declines it.
//!
//! Deviations from the Go source:
//! - Go's `runtime.ElicitationRequestEvent` carries `Meta`; the Rust runtime
//!   `Event::ElicitationRequest` does not port it yet (reported to the
//!   coordinator). [`ElicitationRequest::meta`] is therefore always `None`
//!   until the runtime adds it, which degrades the OAuth-flow and
//!   sensitive-label refusals of [`new_pending_elicitation`].
//! - The server-coupled sinks (`onElicitation`, `onClosed`,
//!   `endElicitations`, `declineElicitation`, `answerElicitations`) and the
//!   `liveRun`/`parkedRun` they live on belong to `server.rs`; the runner
//!   side is the [`ElicitationRunner`] seam here.
//! - Go's `badResume` typed error (approval.go `resumeError`, HTTP 400) is
//!   [`ResumeError`] from `approval.rs`; the server turns a failed
//!   [`PendingElicitation::check`] into a resume rejection with its status.
//! - `Elicitations::ready` is a `tokio::sync::Notify` (one stored wake-up,
//!   like Go's capacity-1 channel) instead of a `chan struct{}`.

use std::sync::{Arc, Mutex};

use anyhow::{bail, Result};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use ruagent_runtime::runtime::ElicitationAction;

use crate::agui::approval::{bad_resume, ResumeError};
use crate::agui::elicitationform::{self, Form};
use crate::agui::events::Interrupt;
use crate::agui::input::ResumeEntry;

/// Go `interruptReasonInputRequired`.
pub const INTERRUPT_REASON_INPUT_REQUIRED: &str = "input_required";

/// Go `elicitationModeForm` / `elicitationModeURL`.
pub const ELICITATION_MODE_FORM: &str = "form";
pub const ELICITATION_MODE_URL: &str = "url";

/// Go `maxQueuedElicitations`: bounds the requests a run holds before it
/// parks.
pub const MAX_QUEUED_ELICITATIONS: usize = 16;

/// Go `elicitationActions`: the actions a resume may carry.
pub const ELICITATION_ACTIONS: [&str; 2] = ["accept", "decline"];

/// Go `elicitation.go` `elicitationAnswer`: a decoded elicitation payload,
/// `{action, content}`.
#[derive(Debug, Clone, PartialEq)]
pub struct ElicitationAnswer {
    pub action: String,
    pub content: Option<Map<String, Value>>,
}

/// Go `decodeElicitationAnswer`: reads an elicitation payload; unknown
/// fields are rejected. The content is checked against the form of the
/// interrupt by [`PendingElicitation::check`].
pub fn decode_elicitation_answer(fields: &Map<String, Value>) -> Result<ElicitationAnswer> {
    let mut answer = ElicitationAnswer {
        action: String::new(),
        content: None,
    };
    for (key, value) in fields {
        match key.as_str() {
            "action" => {
                let Some(text) = value.as_str() else {
                    bail!("action must be a string");
                };
                answer.action = text.to_string();
            }
            "content" => {
                let Some(content) = value.as_object() else {
                    bail!("content must be an object");
                };
                answer.content = Some(content.clone());
            }
            other => bail!("unknown field {other:?}"),
        }
    }
    if !ELICITATION_ACTIONS.contains(&answer.action.as_str()) {
        bail!("action must be one of [{}]", ELICITATION_ACTIONS.join(", "));
    }
    Ok(answer)
}

/// Go `runtime.ElicitationRequestEvent`, the fields the interrupt needs.
///
/// `meta` has no counterpart in the Rust runtime event yet (see the module
/// doc); it is `None` until the runtime ports it.
#[derive(Debug, Clone, Default)]
pub struct ElicitationRequest {
    pub session_id: String,
    pub message: String,
    pub mode: String,
    pub schema: Option<Value>,
    pub url: String,
    pub elicitation_id: String,
    pub server_elicitation_id: String,
    pub meta: Option<Map<String, Value>>,
}

/// Go `pendingElicitation`: an elicitation of a run's own session, raised as
/// an `input_required` interrupt.
#[derive(Debug)]
pub struct PendingElicitation {
    pub interrupt_id: String,
    pub request: ElicitationRequest,
    pub mode: String,
    /// The requested schema, in form mode.
    pub form: Option<Form>,
}

impl PendingElicitation {
    /// Go `pendingElicitation.interrupt`: the interrupt the client sees.
    pub fn interrupt(&self, expires_at: &chrono::DateTime<chrono::Utc>) -> Interrupt {
        let mut properties = Map::new();
        properties.insert(
            "action".into(),
            json!({"type": "string", "enum": ELICITATION_ACTIONS}),
        );
        let mut schema = json!({
            "type": "object",
            "properties": properties,
            "required": ["action"],
            "additionalProperties": false,
        });
        let mut metadata = json!({"mode": self.mode});
        match self.mode.as_str() {
            ELICITATION_MODE_FORM => {
                // The server refuses undeclared fields: so does the
                // advertised schema.
                let form = self.form.as_ref().expect("form mode has a form");
                let mut content = form.schema.clone();
                content.insert("additionalProperties".into(), json!(false));
                schema["properties"]["content"] = Value::Object(content);
                // Content answers the form: a decline carries none, an
                // accept the fields the form requires.
                let mut rules = vec![when_action(
                    "decline",
                    json!({"not": {"required": ["content"]}}),
                )];
                let has_required = form
                    .schema
                    .get("required")
                    .and_then(Value::as_array)
                    .is_some_and(|required| !required.is_empty());
                if has_required {
                    rules.push(when_action("accept", json!({"required": ["content"]})));
                }
                schema["allOf"] = Value::Array(rules);
            }
            ELICITATION_MODE_URL => {
                metadata["url"] = Value::String(self.request.url.clone());
            }
            _ => {}
        }
        Interrupt {
            id: self.interrupt_id.clone(),
            reason: INTERRUPT_REASON_INPUT_REQUIRED.into(),
            message: self.request.message.clone(),
            tool_call_id: String::new(),
            response_schema: Some(schema),
            expires_at: expires_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            metadata: Some(
                metadata
                    .as_object()
                    .cloned()
                    .expect("metadata is an object"),
            ),
            subagent_run_id: String::new(),
        }
    }

    /// Go `pendingElicitation.check`: validates the answer to the
    /// elicitation, as advertised by its responseSchema.
    pub fn check(&self, answer: Option<&ElicitationAnswer>) -> Result<(), ResumeError> {
        let Some(answer) = answer else {
            return Err(bad_resume(format!(
                "resume: interrupt {} expects an elicitation answer: {{action, content}}",
                self.interrupt_id
            )));
        };
        let Some(content) = &answer.content else {
            if answer.action != "accept" || self.mode != ELICITATION_MODE_FORM {
                return Ok(());
            }
            // A form without content: every field must be optional.
            let empty = Map::new();
            return match self
                .form
                .as_ref()
                .expect("form mode has a form")
                .validate(&empty)
            {
                Ok(()) => Ok(()),
                Err(e) => Err(bad_resume(format!(
                    "resume: interrupt {} expects content on \"accept\": {e}",
                    self.interrupt_id
                ))),
            };
        };
        if answer.action != "accept" || self.mode != ELICITATION_MODE_FORM {
            return Err(bad_resume(format!(
                "resume: interrupt {} takes content only with action \"accept\" on a form",
                self.interrupt_id
            )));
        }
        self.form
            .as_ref()
            .expect("form mode has a form")
            .validate(content)
            .map_err(|e| {
                bad_resume(format!(
                    "resume: content does not match the form of interrupt {}: {e}",
                    self.interrupt_id
                ))
            })
    }

    /// Go `pendingElicitation.result`: maps the answer to the elicitation
    /// onto the MCP result.
    pub fn result(&self, entry: &ResumeEntry) -> (ElicitationAction, Option<Map<String, Value>>) {
        if entry.cancelled {
            return (ElicitationAction::Cancel, None);
        }
        let elicitation = entry.elicitation.as_ref();
        if elicitation.map(|e| e.action == "decline").unwrap_or(false) {
            return (ElicitationAction::Decline, None);
        }
        if self.mode == ELICITATION_MODE_URL {
            return (ElicitationAction::Accept, None);
        }
        match elicitation.and_then(|e| e.content.clone()) {
            None => (ElicitationAction::Accept, Some(Map::new())),
            Some(content) => (ElicitationAction::Accept, Some(content)),
        }
    }
}

/// Go `whenAction`: an allOf rule that scopes `then` to one action.
fn when_action(action: &str, then: Value) -> Value {
    json!({
        "if": {"properties": {"action": {"const": action}}},
        "then": then,
    })
}

/// Go `newPendingElicitation`: the interrupt for a request the client may
/// answer, or `None` — forms asking for credentials, OAuth flows and unsafe
/// URLs are declined, as over ACP.
pub fn new_pending_elicitation(request: &ElicitationRequest) -> Option<PendingElicitation> {
    if request.message.is_empty()
        || request.message.len() + request.url.len() > elicitationform::MAX_BYTES
        || elicitationform::oauth_flow(request.meta.as_ref())
    {
        return None;
    }
    let mut mode = request.mode.clone();
    if mode.is_empty() {
        mode = ELICITATION_MODE_FORM.into();
        if !request.url.is_empty() || !request.server_elicitation_id.is_empty() {
            mode = ELICITATION_MODE_URL.into();
        }
    }
    let pending = PendingElicitation {
        interrupt_id: format!("interrupt-{}", Uuid::new_v4()),
        request: request.clone(),
        mode: mode.clone(),
        form: None,
    };
    match mode.as_str() {
        ELICITATION_MODE_FORM => {
            if elicitationform::credential_field(&request.message)
                || request
                    .meta
                    .as_ref()
                    .is_some_and(elicitationform::sensitive_labels)
            {
                return None;
            }
            let form = elicitationform::parse(request.schema.as_ref()?).ok()?;
            let mut pending = pending;
            pending.form = Some(form);
            Some(pending)
        }
        ELICITATION_MODE_URL => {
            if !elicitationform::valid_url(&request.url) {
                return None;
            }
            Some(pending)
        }
        _ => None,
    }
}

/// Go `elicitations`: holds the elicitations of a run until it parks on
/// them. The runtime delivers them through its sink, exactly once, and waits
/// for an answer: every request is queued or declined.
#[derive(Debug, Default)]
pub struct Elicitations {
    inner: Mutex<Inner>,
    /// Signals a queued or retired request (Go `ready chan struct{}`,
    /// capacity 1: a `Notify` stores one wake-up the same way).
    ready: tokio::sync::Notify,
}

#[derive(Debug, Default)]
struct Inner {
    closed: bool,
    pending: Vec<Arc<PendingElicitation>>,
    /// The queued requests neither answered nor retired yet, by elicitation
    /// ID.
    raised: Vec<String>,
    /// The queued requests the runtime closed unanswered: their tool stopped
    /// waiting.
    retired: Vec<String>,
    /// The requests a resume delivered an answer to.
    answered: Vec<String>,
}

impl Elicitations {
    /// Go `newElicitations`.
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            ready: tokio::sync::Notify::new(),
        }
    }

    /// Waits for the next queued or retired request, coalescing the signals
    /// like Go's `<-q.ready`.
    pub async fn wait_ready(&self) {
        self.ready.notified().await;
    }

    /// Go `add`: queues `e`. Returns false once the run has ended or the
    /// queue is full.
    pub fn add(&self, e: Arc<PendingElicitation>) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner.closed || inner.pending.len() >= MAX_QUEUED_ELICITATIONS {
            return false;
        }
        inner.raised.push(e.request.elicitation_id.clone());
        inner.pending.push(e);
        drop(inner);
        self.ready.notify_one();
        true
    }

    /// Go `retire`: drops the request id the runtime closed, if it was
    /// queued and not answered — the runtime closes every request, answered
    /// or not.
    pub fn retire(&self, id: &str) {
        let mut inner = self.inner.lock().unwrap();
        if !inner.raised.iter().any(|raised| raised == id) {
            return;
        }
        inner.raised.retain(|raised| raised != id);
        inner.retired.push(id.to_string());
        inner.pending.retain(|e| e.request.elicitation_id != id);
        drop(inner);
        self.ready.notify_one();
    }

    /// Go `isRetired`: reports whether the runtime closed `e` unanswered.
    pub fn is_retired(&self, e: &PendingElicitation) -> bool {
        let inner = self.inner.lock().unwrap();
        inner.retired.contains(&e.request.elicitation_id)
    }

    /// Go `answer`: marks `e` answered; its closure no longer retires it.
    pub fn answer(&self, e: &PendingElicitation) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .raised
            .retain(|raised| *raised != e.request.elicitation_id);
        inner.answered.push(e.request.elicitation_id.clone());
    }

    /// Go `isAnswered`.
    pub fn is_answered(&self, e: &PendingElicitation) -> bool {
        let inner = self.inner.lock().unwrap();
        inner.answered.contains(&e.request.elicitation_id)
    }

    /// Go `live`: drops the retired requests from `asked`.
    pub fn live(&self, mut asked: Vec<Arc<PendingElicitation>>) -> Vec<Arc<PendingElicitation>> {
        asked.retain(|e| !self.is_retired(e));
        asked
    }

    /// Go `take`: returns the queued requests.
    pub fn take(&self) -> Vec<Arc<PendingElicitation>> {
        let mut inner = self.inner.lock().unwrap();
        std::mem::take(&mut inner.pending)
    }

    /// Go `close`: refuses new requests and returns those still queued.
    pub fn close(&self) -> Vec<Arc<PendingElicitation>> {
        let mut inner = self.inner.lock().unwrap();
        inner.closed = true;
        std::mem::take(&mut inner.pending)
    }
}

/// The runner side of Go `run.rt.ResumeElicitation`: delivers one elicitation
/// answer to the waiting tool. The `server.rs` port binds this to the
/// runtime's resume path.
#[async_trait::async_trait]
pub trait ElicitationRunner: Send + Sync {
    /// Go `ResumeElicitation(ctx, action, content, elicitationID)`. The
    /// content is user data: never log it.
    async fn resume_elicitation(
        &self,
        action: ElicitationAction,
        content: Option<&Map<String, Value>>,
        elicitation_id: &str,
    ) -> Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn form_request(schema: Value) -> ElicitationRequest {
        ElicitationRequest {
            session_id: "s1".into(),
            message: "Pick one".into(),
            mode: String::new(),
            schema: Some(schema),
            url: String::new(),
            elicitation_id: "e1".into(),
            server_elicitation_id: String::new(),
            meta: None,
        }
    }

    #[test]
    fn decode_accepts_action_and_content() {
        let answer = decode_elicitation_answer(
            &json!({
                "action": "accept",
                "content": {"choice": "a"},
            })
            .as_object()
            .unwrap()
            .clone(),
        )
        .unwrap();
        assert_eq!(answer.action, "accept");
        assert_eq!(answer.content.unwrap()["choice"], json!("a"));
    }

    #[test]
    fn decode_accepts_a_bare_action() {
        let answer =
            decode_elicitation_answer(&json!({"action": "decline"}).as_object().unwrap().clone())
                .unwrap();
        assert_eq!(answer.action, "decline");
        assert_eq!(answer.content, None);
    }

    #[test]
    fn decode_refuses_unknown_fields() {
        assert!(decode_elicitation_answer(
            &json!({"action": "accept", "extra": 1})
                .as_object()
                .unwrap()
                .clone()
        )
        .is_err());
    }

    #[test]
    fn decode_refuses_bad_action_and_content() {
        assert!(
            decode_elicitation_answer(&json!({"action": 1}).as_object().unwrap().clone()).is_err()
        );
        assert!(
            decode_elicitation_answer(&json!({"content": 1}).as_object().unwrap().clone()).is_err()
        );
        assert!(decode_elicitation_answer(
            &json!({"action": "maybe"}).as_object().unwrap().clone()
        )
        .is_err());
        assert!(decode_elicitation_answer(&json!({}).as_object().unwrap().clone()).is_err());
    }

    #[test]
    fn new_pending_defaults_to_form_mode() {
        let pending = new_pending_elicitation(&form_request(json!({
            "type": "object",
            "properties": {"choice": {"type": "string", "enum": ["a", "b"]}},
        })))
        .expect("a valid form is pending");
        assert_eq!(pending.mode, ELICITATION_MODE_FORM);
        assert!(pending.form.is_some());
    }

    #[test]
    fn new_pending_refuses_credential_forms() {
        // The message asks for a credential.
        let mut request = form_request(json!({"type": "object", "properties": {}}));
        request.message = "Your password".into();
        assert!(new_pending_elicitation(&request).is_none());
        // An unsupported schema is refused too.
        let request = form_request(json!({"type": "string"}));
        assert!(new_pending_elicitation(&request).is_none());
    }

    #[test]
    fn new_pending_uses_url_mode() {
        let mut request = form_request(Value::Null);
        request.url = "https://example.com/consent".into();
        let pending = new_pending_elicitation(&request).expect("a valid URL is pending");
        assert_eq!(pending.mode, ELICITATION_MODE_URL);
        assert!(pending.form.is_none());
        // An unsafe URL is refused.
        request.url = "javascript:alert(1)".into();
        assert!(new_pending_elicitation(&request).is_none());
    }

    #[test]
    fn interrupt_advertises_the_form_schema() {
        let pending = new_pending_elicitation(&form_request(json!({
            "type": "object",
            "properties": {"choice": {"type": "string"}},
            "required": ["choice"],
        })))
        .expect("pending");
        let interrupt = pending.interrupt(
            &chrono::DateTime::parse_from_rfc3339("2026-12-26T00:00:00Z")
                .unwrap()
                .with_timezone(&chrono::Utc),
        );
        assert_eq!(interrupt.reason, INTERRUPT_REASON_INPUT_REQUIRED);
        assert_eq!(interrupt.metadata.unwrap()["mode"], json!("form"));
        let schema = interrupt.response_schema.unwrap();
        // The advertised schema refuses undeclared fields and demands the
        // content on an accept of a form with required fields.
        assert_eq!(schema["additionalProperties"], json!(false));
        assert_eq!(
            schema["properties"]["content"]["additionalProperties"],
            json!(false)
        );
        let rules = schema["allOf"].as_array().unwrap();
        assert_eq!(rules.len(), 2);
        assert_eq!(
            rules[0]["if"]["properties"]["action"]["const"],
            json!("decline")
        );
        assert_eq!(rules[0]["then"], json!({"not": {"required": ["content"]}}));
        assert_eq!(
            rules[1]["if"]["properties"]["action"]["const"],
            json!("accept")
        );
        assert_eq!(rules[1]["then"], json!({"required": ["content"]}));
    }

    #[test]
    fn check_validates_answers_against_the_form() {
        let pending = new_pending_elicitation(&form_request(json!({
            "type": "object",
            "properties": {"choice": {"type": "string"}},
            "required": ["choice"],
        })))
        .expect("pending");
        // No answer at all: refused.
        assert!(pending.check(None).is_err());
        // A valid accept.
        let good = ElicitationAnswer {
            action: "accept".into(),
            content: Some(json!({"choice": "a"}).as_object().unwrap().clone()),
        };
        assert!(pending.check(Some(&good)).is_ok());
        // Content on a non-form: refused (URL mode below).
        let bad = ElicitationAnswer {
            action: "accept".into(),
            content: Some(json!({"other": 1}).as_object().unwrap().clone()),
        };
        assert!(pending.check(Some(&bad)).is_err());
        // A decline without content passes.
        let decline = ElicitationAnswer {
            action: "decline".into(),
            content: None,
        };
        assert!(pending.check(Some(&decline)).is_ok());
    }

    #[test]
    fn result_maps_answers_to_mcp_results() {
        let pending = new_pending_elicitation(&form_request(json!({
            "type": "object",
            "properties": {"choice": {"type": "string"}},
        })))
        .expect("pending");
        let entry = |cancelled: bool, action: Option<&str>| ResumeEntry {
            interrupt_id: pending.interrupt_id.clone(),
            cancelled,
            decision: String::new(),
            reason: String::new(),
            grant: None,
            elicitation: action.map(|action| ElicitationAnswer {
                action: action.into(),
                content: None,
            }),
        };
        let (act, content) = pending.result(&entry(true, None));
        assert_eq!(act, ElicitationAction::Cancel);
        assert_eq!(content, None);
        let (act, _) = pending.result(&entry(false, Some("decline")));
        assert_eq!(act, ElicitationAction::Decline);
        // An accept without content on a form: an empty object.
        let (act, content) = pending.result(&entry(false, Some("accept")));
        assert_eq!(act, ElicitationAction::Accept);
        assert_eq!(content, Some(Map::new()));
    }

    #[tokio::test]
    async fn queue_bounds_and_lifecycle() {
        let queue = Elicitations::new();
        let make = |id: &str| {
            Arc::new(PendingElicitation {
                interrupt_id: format!("interrupt-{id}"),
                request: ElicitationRequest {
                    elicitation_id: id.into(),
                    ..Default::default()
                },
                mode: ELICITATION_MODE_FORM.into(),
                form: None,
            })
        };
        // The queue holds at most MAX_QUEUED_ELICITATIONS.
        for i in 0..MAX_QUEUED_ELICITATIONS {
            assert!(queue.add(make(&format!("e{i}"))), "e{i}");
        }
        assert!(!queue.add(make("overflow")));
        // take drains it.
        assert_eq!(queue.take().len(), MAX_QUEUED_ELICITATIONS);
        // retire only knows queued requests.
        queue.add(make("e0"));
        queue.retire("e0");
        queue.add(make("e1"));
        queue.retire("unknown");
        let queued = queue.take();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].request.elicitation_id, "e1");
        // answer marks, close refuses.
        queue.add(make("e2"));
        let queued = queue.take();
        queue.answer(&queued[0]);
        assert!(queue.is_answered(&queued[0]));
        assert!(!queue.is_retired(&queued[0]));
        queue.retire("e2");
        // An answered request is no longer retired: its closure stops at
        // the answer (Go: retire refuses ids outside `raised`).
        assert!(!queue.is_retired(&queued[0]));
        let closed = queue.close();
        assert!(closed.is_empty());
        assert!(!queue.add(make("late")));
    }
}
