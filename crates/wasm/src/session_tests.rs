//! Key paths of Go `runtime_test.go` / `bridge_test.go` over a scripted backend.

use super::*;
use pretty_assertions::assert_eq;

#[derive(Default)]
struct Answers {
    confirms: Mutex<Vec<Resume>>,
    elicitations: Mutex<Vec<(String, String)>>,
}

impl Responder for Answers {
    fn confirm(&self, req: Resume) -> Result<(), String> {
        self.confirms.lock().unwrap().push(req);
        Ok(())
    }
    fn respond_to_elicitation(
        &self,
        id: &str,
        action: &str,
        _: Option<Map<String, Value>>,
    ) -> Result<(), String> {
        self.elicitations
            .lock()
            .unwrap()
            .push((id.into(), action.into()));
        Ok(())
    }
}

#[derive(Default)]
struct Fake {
    turns: Vec<Vec<Input>>,
    answers: Arc<Answers>,
    restarts: usize,
    closes: usize,
    last: String,
}

impl Backend for Fake {
    fn send(&mut self, _prompt: &str) -> Result<Box<dyn Iterator<Item = Input> + '_>, String> {
        if self.turns.is_empty() {
            return Err("no scripted turn".into());
        }
        Ok(Box::new(self.turns.remove(0).into_iter()))
    }
    fn responder(&self) -> Arc<dyn Responder> {
        self.answers.clone()
    }
    fn last_assistant_content(&self) -> String {
        self.last.clone()
    }
    fn restart(&mut self) -> Result<(), String> {
        self.restarts += 1;
        Ok(())
    }
    fn close(&mut self) -> Result<(), String> {
        self.closes += 1;
        Ok(())
    }
}

fn rt(v: Value) -> Input {
    Input::Runtime(v)
}

fn usage(i: i64, o: i64) -> Input {
    rt(
        json!({"type": "token_usage", "usage": {"context_length": 1, "context_limit": 2, "cost": 0.0, "last_message": {"input_tokens": i, "output_tokens": o}}}),
    )
}

fn confirmation(id: &str) -> Input {
    rt(
        json!({"type": "tool_call_confirmation", "tool_call": {"id": id, "function": {"name": "echo", "arguments": "{}"}}}),
    )
}

// Go TestSendStreamsTextReasoningAndUsage.
#[test]
fn send_streams_and_sums_usage() {
    let fake = Fake {
        turns: vec![vec![
            rt(json!({"type": "agent_choice", "content": "hi", "message_id": "m"})),
            usage(10, 5),
            usage(3, 2),
            Input::Done,
        ]],
        last: "hi".into(),
        ..Default::default()
    };
    let mut s = ChatSession::new(fake);
    let mut seen = Vec::new();
    let result = s
        .send("q", |e| seen.push(e["type"].as_str().unwrap().to_string()))
        .unwrap();
    assert_eq!(
        result,
        json!({"message": {"role": "assistant", "content": "hi"}, "usage": {"input_tokens": 13, "output_tokens": 7}})
    );
    assert_eq!(seen, ["delta", "usage", "usage", "finish"]);
}

// Go TestToolCallAsksForConfirmation + TestConfirmRejectsWhenNothingIsPending.
#[test]
fn confirmation_is_answered_during_the_turn() {
    let fake = Fake {
        turns: vec![vec![confirmation("c1")]],
        ..Default::default()
    };
    let answers = fake.answers.clone();
    let mut s = ChatSession::new(fake);
    assert_eq!(
        s.confirm("approve", "", "").unwrap_err(),
        ERR_NO_CONFIRMATION
    );
    let h = s.handle();
    s.send("q", |e| {
        if e["type"] == "tool_confirmation" {
            assert_eq!(h.pending(), "c1");
            h.confirm("approve_tool", "echo", "").unwrap();
        }
    })
    .unwrap();
    assert_eq!(
        *answers.confirms.lock().unwrap(),
        [Resume::ApproveTool("echo".into())]
    );
    // The turn ended: a late answer is refused rather than dropped silently.
    assert_eq!(
        s.confirm("approve", "", "").unwrap_err(),
        ERR_NO_CONFIRMATION
    );
}

#[test]
fn track_confirmation_clears_only_its_call() {
    let h = ChatSession::new(Fake::default()).handle();
    h.track_confirmation(&json!({"type": "tool_confirmation", "id": "a"}));
    h.track_confirmation(&json!({"type": "tool_result", "id": "b"}));
    assert_eq!(h.pending(), "a");
    h.track_confirmation(&json!({"type": "tool_call", "id": "a"}));
    assert_eq!(h.pending(), "");
}

// Go TestAbortCancelsTurnAndKeepsSessionUsable / TestUnansweredConfirmationDoesNotHangWhenAborted.
#[test]
fn abort_cuts_the_turn_and_session_stays_usable() {
    let fake = Fake {
        turns: vec![
            vec![
                confirmation("c1"),
                rt(json!({"type": "warning", "message": "late"})),
            ],
            vec![Input::Done],
        ],
        ..Default::default()
    };
    let mut s = ChatSession::new(fake);
    let handle = s.handle();
    let mut seen = Vec::new();
    let err = s
        .send("q", |e| {
            seen.push(e["type"].clone());
            handle.abort();
        })
        .unwrap_err();
    assert_eq!(err, ERR_ABORTED);
    assert_eq!(
        seen,
        [json!("tool_confirmation")],
        "nothing is emitted after the abort"
    );
    assert_eq!(s.pending(), "");
    s.send("again", |_| {}).unwrap();
}

// Go TestModelErrorRejectsWithoutFinish.
#[test]
fn model_error_rejects() {
    let fake = Fake {
        turns: vec![vec![Input::Error("boom".into())]],
        ..Default::default()
    };
    assert_eq!(
        ChatSession::new(fake).send("q", |_| {}).unwrap_err(),
        "boom"
    );
}

// Go TestRestartStartsFreshConversation / TestCloseIsIdempotentAndRejectsSend.
#[test]
fn restart_and_close() {
    let mut s = ChatSession::new(Fake::default());
    s.restart().unwrap();
    assert_eq!(s.backend.restarts, 1);
    s.close().unwrap();
    s.close().unwrap();
    assert_eq!(s.backend.closes, 1);
    assert_eq!(s.send("q", |_| {}).unwrap_err(), ERR_CLOSED);
    assert_eq!(s.restart().unwrap_err(), ERR_CLOSED);
}

// Go TestConcurrentSendIsRejected / TestSendIsRejectedWhileRestarting.
#[test]
fn reentrant_send_and_restart_are_rejected() {
    let mut s = ChatSession::new(Fake::default());
    s.handle.state.lock().unwrap().active = true;
    assert_eq!(s.send("q", |_| {}).unwrap_err(), ERR_RUN_ACTIVE);
    let mut s = ChatSession::new(Fake::default());
    s.handle.state.lock().unwrap().restarting = true;
    assert_eq!(s.send("q", |_| {}).unwrap_err(), ERR_RESTARTING);
}

// Go TestResumeRequest.
#[test]
fn resume_request_maps_decisions() {
    assert_eq!(
        resume_request("approve_tool", "echo", "").unwrap(),
        Resume::ApproveTool("echo".into())
    );
    assert_eq!(
        resume_request("reject", "", "no").unwrap(),
        Resume::Reject("no".into())
    );
    assert_eq!(
        resume_request("approve_tool", "", "").unwrap_err(),
        "approve_tool requires toolName"
    );
    assert!(resume_request("yes", "", "")
        .unwrap_err()
        .starts_with("unknown decision \"yes\""));
}

// Go answer(): a bad reply falls back to reject / decline.
#[test]
fn answer_falls_back_to_reject_and_decline() {
    let s = ChatSession::new(Fake::default());
    let answers = s.backend.answers.clone();
    let h = s.handle();
    h.state.lock().unwrap().pending = "c1".into();
    h.answer(
        &json!({"type": "tool_confirmation", "id": "c1"}),
        &json!("maybe"),
    );
    assert_eq!(
        *answers.confirms.lock().unwrap(),
        [Resume::Reject("unknown decision \"maybe\" (approve, approve_tool, approve_balanced, approve_autonomous, reject)".into())]
    );
    h.answer(
        &json!({"type": "elicitation", "id": "e1"}),
        &json!({"action": "explode"}),
    );
    assert_eq!(
        *answers.elicitations.lock().unwrap(),
        [("e1".to_string(), "decline".to_string())]
    );
}

// Go TestCompatChatHandlerAnswersConfirmation / TestCompatChatDeclinesConfirmationWithoutHandler.
#[test]
fn compat_chat_answers_from_the_handler_and_closes() {
    let fake = Fake {
        turns: vec![vec![confirmation("c1"), Input::Done]],
        last: "ok".into(),
        ..Default::default()
    };
    let answers = fake.answers.clone();
    let result = compat_chat(ChatSession::new(fake), "q", |e| {
        if e["type"] == "tool_confirmation" {
            json!(true)
        } else {
            Value::Null
        }
    })
    .unwrap();
    assert_eq!(result["message"]["content"], "ok");
    assert_eq!(*answers.confirms.lock().unwrap(), [Resume::Approve]);
    // No answer from the handler (undefined) rejects.
    let fake = Fake {
        turns: vec![vec![confirmation("c2")]],
        ..Default::default()
    };
    let answers = fake.answers.clone();
    compat_chat(ChatSession::new(fake), "q", |_| Value::Null).unwrap();
    assert_eq!(
        *answers.confirms.lock().unwrap(),
        [Resume::Reject(String::new())]
    );
}
