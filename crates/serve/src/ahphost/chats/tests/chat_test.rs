//! Port of `pkg/ahphost/chats/chat_test.go`.

use std::collections::BTreeMap;
use std::sync::Arc;

use ruagent_runtime::runtime::event::ERROR_CODE_RATE_LIMITED;
use ruagent_runtime::runtime::{ElicitationAction, Event};
use serde_json::json;
use tokio::sync::{mpsc, Notify};

use super::harness::{action_type, eventually, rpc_code, SubEvent, CLIENT_ID};
use super::host_test::*;
use crate::ahphost::chats::chat_actions::open_input;
use crate::ahphost::chats::clienttools::run_by;
use crate::ahphost::reduce::apply_action_to_session;
use crate::ahphost::types::{
    ActionType, ChatForkOrigin, ChatInputAnswer, ChatInputAnswerState, ChatInputAnswerValue,
    ChatInputAnswered, ChatInputCompletedAction, ChatInputQuestion, ChatInputQuestionKind,
    ChatInputResponseKind, ChatOrigin, ChatPendingMessageRemovedAction,
    ChatPendingMessageSetAction, ChatState, ChatToolCallCompleteAction,
    ChatToolCallConfirmedAction, ChatTruncatedAction, ChatTurnResumeAction, PendingMessageKind,
    ResponsePart, SessionActiveClient, SessionActiveClientSetAction,
    SessionDefaultChatChangedAction, SessionInputRequest, SnapshotState, StateAction,
    StringOrMarkdown, SubscribeResult, ToolCallResult, ToolCallState, ToolDefinition,
    ToolResultContent, ToolResultContentType, ToolResultTextContent, TurnState,
    ERROR_CODE_INVALID_PARAMS,
};

/// Go `echoed`: reports whether the host echoed a client action of this
/// type.
fn echoed(m: &ChatMirror, want: ActionType) -> bool {
    m.envelopes
        .iter()
        .any(|env| env.origin.is_some() && want.as_wire() == action_type(&env.action))
}

fn turn_ids(state: &ChatState) -> Vec<String> {
    state.turns.iter().map(|t| t.id.clone()).collect()
}

/// Go `echoes`: replies with the user's text.
fn echoes(turn: &FakeTurn) {
    turn.emit(Event::agent_choice(
        "root",
        "s",
        &format!("re: {}", turn.text),
        "",
    ));
}

fn echo_script() -> Option<Script> {
    script(|turn: FakeTurn| async move { echoes(&turn) })
}

fn truncated(turn_id: Option<&str>) -> StateAction {
    StateAction::ChatTruncated(ChatTruncatedAction {
        r#type: ActionType::ChatTruncated,
        turn_id: turn_id.map(String::from),
    })
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[tokio::test]
async fn truncate_cuts_the_agents_history() {
    let h = start_host(echo_script());
    let (client, _) = h.host.connect(&[]).await;
    let chat = create_session(&client).await;
    let mut m = mirror_chat(&client, &chat).await;
    for id in ["t1", "t2"] {
        start_turn(&client, &chat, id, id).await;
        m.until(turn_ended(id)).await;
    }

    // Truncate and start again at once: the new turn runs on the cut history.
    client.dispatch(&chat, truncated(Some("t1"))).await;
    start_turn(&client, &chat, "t3", "t3").await;
    m.until(turn_ended("t3")).await;

    assert_eq!(turn_ids(&m.state), strings(&["t1", "t3"]));
    assert_eq!(
        h.backend.chat(0).history_snapshot(),
        strings(&["t1", "reply", "t3", "reply"])
    );
    assert_converged(&client, &m).await;
}

#[tokio::test]
async fn truncate_all_stops_the_running_turn() {
    let h = start_host(script(|turn: FakeTurn| async move {
        turn.emit(Event::agent_choice("root", "s", "working", ""));
        turn.ctx.cancelled().await;
    }));
    let (client, _) = h.host.connect(&[]).await;
    let chat = create_session(&client).await;
    let mut m = mirror_chat(&client, &chat).await;
    start_turn(&client, &chat, "t1", "go").await;
    m.until(|s| {
        s.active_turn
            .as_ref()
            .is_some_and(|t| !t.response_parts.is_empty())
    })
    .await;

    client.dispatch(&chat, truncated(None)).await;
    m.until(|s| s.active_turn.is_none()).await;

    assert!(m.state.turns.is_empty());
    let backend = h.backend.clone();
    eventually(move || backend.chat(0).history_snapshot().is_empty()).await;
}

#[tokio::test]
async fn resume_continues_a_failed_turn() {
    let h = start_host(script(|turn: FakeTurn| async move {
        if !turn.text.is_empty() {
            turn.emit(Event::agent_choice("root", "s", "partial", ""));
            turn.emit(Event::error_for_session(
                "",
                ERROR_CODE_RATE_LIMITED,
                "slow down",
            ));
            return;
        }
        turn.emit(Event::agent_choice("root", "s", "resumed", ""));
    }));
    let (client, _) = h.host.connect(&[]).await;
    let chat = create_session(&client).await;
    let mut m = mirror_chat(&client, &chat).await;
    start_turn(&client, &chat, "t1", "go").await;
    m.until(turn_ended("t1")).await;
    assert_eq!(last_turn(&m.state).unwrap().state, TurnState::Error);

    client
        .dispatch(
            &chat,
            StateAction::ChatTurnResume(ChatTurnResumeAction {
                r#type: ActionType::ChatTurnResume,
                turn_id: "t1".into(),
            }),
        )
        .await;
    m.until(|s| {
        s.active_turn.is_none() && last_turn(s).is_some_and(|t| t.state == TurnState::Complete)
    })
    .await;

    let parts = &last_turn(&m.state).unwrap().response_parts;
    assert_eq!(parts.len(), 3);
    assert!(matches!(&parts[0], ResponsePart::Markdown(md) if md.content == "partial"));
    assert!(matches!(&parts[1], ResponsePart::Error(_)));
    assert!(matches!(&parts[2], ResponsePart::Markdown(md) if md.content == "resumed"));
    assert_eq!(
        h.backend.chat(0).history_snapshot(),
        strings(&["go", "reply", "reply"]),
        "a resume adds no user message"
    );
    assert_converged(&client, &m).await;
}

#[tokio::test]
async fn fork_and_side_chat_branch_the_history() {
    let h = start_host(echo_script());
    let (client, _) = h.host.connect(&[]).await;
    let chat = create_session(&client).await;
    let mut m = mirror_chat(&client, &chat).await;
    for id in ["t1", "t2"] {
        start_turn(&client, &chat, id, id).await;
        m.until(turn_ended(id)).await;
    }

    client
        .request(
            "createChat",
            json!({
                "channel": SESSION_URI, "chat": "ahp-chat:/fork",
                "source": { "kind": "fork", "chat": chat, "turnId": "t1" },
            }),
        )
        .await
        .unwrap();
    client
        .request(
            "createChat",
            json!({
                "channel": SESSION_URI, "chat": "ahp-chat:/side",
                "source": { "kind": "sideChat", "chat": chat, "turnId": "t2", "selection": { "text": "re: t2" } },
            }),
        )
        .await
        .unwrap();

    let mut fork = mirror_chat(&client, "ahp-chat:/fork").await;
    assert_eq!(turn_ids(&fork.state), strings(&["t1"]));
    assert!(matches!(
        fork.state.origin,
        Some(ChatOrigin::Fork(ChatForkOrigin { .. }))
    ));
    assert_eq!(
        h.backend.chat(1).history_snapshot(),
        strings(&["t1", "reply"])
    );

    let side = mirror_chat(&client, "ahp-chat:/side").await;
    assert!(side.state.turns.is_empty());
    let history = h.backend.chat(2).history_snapshot();
    assert_eq!(history.len(), 5);
    assert!(history[4].contains("re: t2"));

    // The fork knows where its copied turn ends.
    start_turn(&client, "ahp-chat:/fork", "f1", "f1").await;
    fork.until(turn_ended("f1")).await;
    client
        .dispatch("ahp-chat:/fork", truncated(Some("t1")))
        .await;
    fork.until(|s| s.turns.len() == 1).await;
    let backend = h.backend.clone();
    eventually(move || backend.chat(1).history_snapshot().len() == 2).await;

    let err = client
        .request(
            "createChat",
            json!({
                "channel": SESSION_URI, "chat": "ahp-chat:/bad",
                "source": { "kind": "fork", "chat": chat, "turnId": "nope" },
            }),
        )
        .await;
    assert_eq!(rpc_code(err), ERROR_CODE_INVALID_PARAMS);
}

fn pending_set(kind: PendingMessageKind, id: &str, text: &str) -> StateAction {
    StateAction::ChatPendingMessageSet(ChatPendingMessageSetAction {
        r#type: ActionType::ChatPendingMessageSet,
        kind,
        id: id.into(),
        message: user_message(text),
    })
}

#[tokio::test]
async fn queued_messages_start_turns_in_order() {
    let release = Arc::new(Notify::new());
    let gate = release.clone();
    let h = start_host(script(move |turn: FakeTurn| {
        let gate = gate.clone();
        async move {
            if turn.text == "first" {
                tokio::select! {
                    _ = gate.notified() => {}
                    _ = turn.ctx.cancelled() => {}
                }
            }
            echoes(&turn);
        }
    }));
    let (client, _) = h.host.connect(&[]).await;
    let chat = create_session(&client).await;
    let mut m = mirror_chat(&client, &chat).await;
    start_turn(&client, &chat, "t1", "first").await;
    for text in ["second", "third"] {
        client
            .dispatch(
                &chat,
                pending_set(PendingMessageKind::Queued, &format!("q-{text}"), text),
            )
            .await;
    }
    m.until(|s| s.queued_messages.len() == 2).await;
    release.notify_one();

    m.until(|s| s.turns.len() == 3 && s.active_turn.is_none())
        .await;
    let texts: Vec<String> = m
        .state
        .turns
        .iter()
        .map(|t| t.message.text.clone())
        .collect();
    assert_eq!(texts, strings(&["first", "second", "third"]));
    assert!(m.state.queued_messages.is_empty());
    assert_converged(&client, &m).await;
}

#[tokio::test]
async fn steering_reaches_the_running_turn() {
    let steer = Arc::new(Notify::new());
    let gate = steer.clone();
    let h = start_host(script(move |turn: FakeTurn| {
        let gate = gate.clone();
        async move {
            turn.emit(Event::agent_choice("root", "s", "thinking", ""));
            tokio::select! {
                _ = gate.notified() => {}
                _ = turn.ctx.cancelled() => return,
            }
            turn.read_steers();
        }
    }));
    let (client, _) = h.host.connect(&[]).await;
    let chat = create_session(&client).await;
    let mut m = mirror_chat(&client, &chat).await;
    start_turn(&client, &chat, "t1", "go").await;
    m.until(|s| {
        s.active_turn
            .as_ref()
            .is_some_and(|t| !t.response_parts.is_empty())
    })
    .await;

    for id in ["s1", "s2"] {
        client
            .dispatch(
                &chat,
                pending_set(PendingMessageKind::Steering, id, &format!("also {id}")),
            )
            .await;
    }
    // Withdrawn before the agent reads it.
    client
        .dispatch(
            &chat,
            StateAction::ChatPendingMessageRemoved(ChatPendingMessageRemovedAction {
                r#type: ActionType::ChatPendingMessageRemoved,
                kind: PendingMessageKind::Steering,
                id: "s2".into(),
            }),
        )
        .await;
    m.until_with(|m| echoed(m, ActionType::ChatPendingMessageRemoved))
        .await;
    assert_eq!(m.state.queued_messages.len(), 1);
    steer.notify_one();

    m.until(turn_ended("t1")).await;
    assert!(
        m.state.queued_messages.is_empty(),
        "the host reports the read steer"
    );
    assert!(m.rejected.is_empty());
    assert_converged(&client, &m).await;
}

fn submitted(v: ChatInputAnswerValue) -> ChatInputAnswer {
    ChatInputAnswer::Submitted(ChatInputAnswered {
        state: ChatInputAnswerState::Submitted,
        value: v,
    })
}

fn number(v: f64) -> ChatInputAnswerValue {
    serde_json::from_value(json!({ "kind": "number", "value": v })).expect("number answer")
}

fn selected(v: &str) -> ChatInputAnswerValue {
    serde_json::from_value(json!({ "kind": "selected", "value": v })).expect("selected answer")
}

#[tokio::test]
async fn agent_questions_become_input_requests() {
    let (answers_tx, mut answers_rx) = mpsc::unbounded_channel();
    let h = start_host(script(move |turn: FakeTurn| {
        let answers = answers_tx.clone();
        async move {
            let e = Event::ElicitationRequest {
                ctx: ruagent_runtime::runtime::event::AgentContext::new(""),
                message: "Deploy?".into(),
                mode: String::new(),
                schema: Some(json!({
                    "type": "object",
                    "properties": {
                        "env": { "type": "string", "enum": ["staging", "prod"] },
                        "count": { "type": "integer", "minimum": 1 },
                    },
                    "required": ["env"],
                })),
                url: String::new(),
                elicitation_id: "e1".into(),
                server_elicitation_id: String::new(),
            };
            if let Some(answer) = turn.ask(e).await {
                let _ = answers.send(answer);
            }
        }
    }));
    let (client, _) = h.host.connect(&[]).await;
    let chat = create_session(&client).await;
    let mut m = mirror_chat(&client, &chat).await;
    start_turn(&client, &chat, "t1", "deploy").await;
    m.until(|s| open_input(s, "e1").is_some()).await;
    assert!(m
        .state
        .status
        .has(crate::ahphost::types::SessionStatus::INPUT_NEEDED));
    let request = open_input(&m.state, "e1").unwrap().clone();
    assert_eq!(request.questions.len(), 2);
    // Go's ChatInputNumberQuestion carries both kinds; the Rust union names
    // the integer kind as its own variant.
    let ChatInputQuestion::Integer(number_q) = &request.questions[0] else {
        panic!("got {:?}", request.questions[0]);
    };
    assert_eq!(number_q.kind, ChatInputQuestionKind::Integer);
    assert!(matches!(
        &request.questions[1],
        ChatInputQuestion::SingleSelect(_)
    ));

    let complete = |answers: BTreeMap<String, ChatInputAnswer>| {
        StateAction::ChatInputCompleted(ChatInputCompletedAction {
            r#type: ActionType::ChatInputCompleted,
            request_id: "e1".into(),
            response: ChatInputResponseKind::Accept,
            answers,
        })
    };
    // The required question is missing: rejected, still open.
    client
        .dispatch(
            &chat,
            complete(BTreeMap::from([(
                "count".to_string(),
                submitted(number(2.0)),
            )])),
        )
        .await;
    m.until_with(|m| m.rejected.len() == 1).await;
    client
        .dispatch(
            &chat,
            complete(BTreeMap::from([
                ("env".to_string(), submitted(selected("prod"))),
                ("count".to_string(), submitted(number(2.0))),
            ])),
        )
        .await;

    let answer = answers_rx.recv().await.unwrap();
    assert_eq!(answer.action, ElicitationAction::Accept);
    assert_eq!(
        serde_json::Value::Object(answer.content.unwrap()),
        json!({ "env": "prod", "count": 2 })
    );
    m.until(turn_ended("t1")).await;
    assert_converged(&client, &m).await;
}

#[tokio::test]
async fn tool_arguments_and_output_stream() {
    let h = start_host(script(|turn: FakeTurn| async move {
        let def = tool("shell");
        for args in [r#"{"cmd":"#, r#""ls"}"#] {
            turn.emit(Event::partial_tool_call(
                tool_call("c1", "shell", args),
                def.clone(),
                "root",
            ));
        }
        turn.emit(Event::tool_call(
            tool_call("c1", "shell", r#"{"cmd":"ls"}"#),
            def.clone(),
            "root",
        ));
        for output in ["a\n", "b\n"] {
            turn.emit(Event::ToolCallOutput {
                ctx: ruagent_runtime::runtime::event::AgentContext::new("root"),
                tool_call_id: "c1".into(),
                tool_definition: def.clone(),
                output: output.into(),
            });
        }
    }));
    let (client, _) = h.host.connect(&[]).await;
    let chat = create_session(&client).await;
    let mut m = mirror_chat(&client, &chat).await;
    start_turn(&client, &chat, "t1", "go").await;

    m.until(|s| {
        let Some(turn) = &s.active_turn else {
            return false;
        };
        let Some(ResponsePart::ToolCall(tc)) = turn.response_parts.first() else {
            return false;
        };
        let ToolCallState::Running(running) = &tc.tool_call else {
            return false;
        };
        running.content.len() == 1
            && matches!(&running.content[0], ToolResultContent::Text(t) if t.text == "a\nb\n")
    })
    .await;
    m.until(turn_ended("t1")).await;
    assert_converged(&client, &m).await;
}

#[tokio::test]
async fn session_summarizes_what_chats_wait_for() {
    let h = start_host(script(|turn: FakeTurn| async move {
        turn.emit(Event::tool_call_confirmation(
            tool_call("c1", "shell", ""),
            tool("shell"),
            "root",
        ));
        turn.resumed().await;
    }));
    let (client, _) = h.host.connect(&[]).await;
    let chat = create_session(&client).await;
    let (snap, mut sub) = client.subscribe(SESSION_URI).await.unwrap();
    let snapshot = snap.snapshot.unwrap();
    let SnapshotState::SessionState(mut session) = snapshot.state else {
        panic!("not a session");
    };
    let from_seq = snapshot.from_seq;

    start_turn(&client, &chat, "t1", "go").await;
    while session.input_needed.len() != 1 {
        if let SubEvent::Action(a) = sub.expect("input needed").await {
            if a.server_seq > from_seq {
                apply_action_to_session(&mut session, &a.action);
            }
        }
    }
    let SessionInputRequest::ToolConfirmation(request) = session.input_needed[0].clone() else {
        panic!("not a tool confirmation");
    };
    assert_eq!(request.chat, chat);
    assert_eq!(request.turn_id, "t1");

    client
        .dispatch(
            &chat,
            StateAction::ChatToolCallConfirmed(ChatToolCallConfirmedAction {
                r#type: ActionType::ChatToolCallConfirmed,
                turn_id: "t1".into(),
                tool_call_id: tool_call_id_of(&request.tool_call),
                approved: false,
                ..ChatToolCallConfirmedAction::default()
            }),
        )
        .await;
    while !session.input_needed.is_empty() {
        if let SubEvent::Action(a) = sub.expect("input cleared").await {
            if a.server_seq > from_seq {
                apply_action_to_session(&mut session, &a.action);
            }
        }
    }
}

#[tokio::test]
async fn session_lists_the_agents_tools() {
    let h = start_host(None);
    let (client, _) = h.host.connect(&[]).await;
    create_session(&client).await;

    let result: SubscribeResult = client
        .request_into("subscribe", json!({ "channel": SESSION_URI }))
        .await
        .unwrap();
    let defs = session_snapshot(result).server_tools;
    assert_eq!(defs.len(), 1);
    assert_eq!(defs[0].name, "read_file");
    assert_eq!(
        defs[0].annotations.as_ref().unwrap().read_only_hint,
        Some(true)
    );
}

#[tokio::test]
async fn client_tools_run_on_the_client() {
    let (got_tx, mut got_rx) = mpsc::unbounded_channel();
    let h = start_host(script(move |turn: FakeTurn| {
        let got = got_tx.clone();
        async move {
            let def = turn.chat.client_tools()[0].clone();
            let call = tool_call("c1", &def.name, "{}");
            turn.emit(Event::partial_tool_call(call.clone(), def.clone(), "root"));
            turn.emit(Event::tool_call(call.clone(), def.clone(), "root"));
            let handler = def.handler.clone().expect("client tool handler");
            let rt = NoRuntime;
            let Ok(result) = handler.call(&turn.ctx, &call, &rt).await else {
                return;
            };
            let _ = got.send(result.output.clone());
            let output = result.output.clone();
            turn.emit(Event::tool_call_response(
                "c1",
                def,
                Some(result),
                &output,
                "root",
            ));
        }
    }));
    let (client, _) = h.host.connect(&[]).await;
    let chat_uri = create_session(&client).await;
    client
        .dispatch(
            SESSION_URI,
            StateAction::SessionActiveClientSet(SessionActiveClientSetAction {
                r#type: ActionType::SessionActiveClientSet,
                active_client: SessionActiveClient {
                    client_id: CLIENT_ID.into(),
                    tools: vec![ToolDefinition {
                        name: "pick_color".into(),
                        description: Some("Asks the user for a color".into()),
                        ..ToolDefinition::default()
                    }],
                    ..SessionActiveClient::default()
                },
            }),
        )
        .await;
    let backend = h.backend.clone();
    eventually(move || backend.chat(0).client_tools().len() == 1).await;

    let mut m = mirror_chat(&client, &chat_uri).await;
    start_turn(&client, &chat_uri, "t1", "go").await;
    m.until(|s| {
        let Some(turn) = &s.active_turn else {
            return false;
        };
        matches!(turn.response_parts.first(), Some(ResponsePart::ToolCall(tc))
            if matches!(&tc.tool_call, ToolCallState::Running(r) if run_by(r, CLIENT_ID)))
    })
    .await;
    client
        .dispatch(
            &chat_uri,
            StateAction::ChatToolCallComplete(ChatToolCallCompleteAction {
                r#type: ActionType::ChatToolCallComplete,
                turn_id: "t1".into(),
                tool_call_id: active_tool_call_id(&m.state),
                result: ToolCallResult {
                    success: true,
                    past_tense_message: StringOrMarkdown::new_plain("Picked a color"),
                    content: vec![ToolResultContent::Text(ToolResultTextContent {
                        r#type: ToolResultContentType::Text,
                        text: "blue".into(),
                    })],
                    ..ToolCallResult::default()
                },
                ..ChatToolCallCompleteAction::default()
            }),
        )
        .await;

    assert_eq!(got_rx.recv().await.unwrap(), "blue");
    m.until(turn_ended("t1")).await;
    let ResponsePart::ToolCall(tc) = &last_turn(&m.state).unwrap().response_parts[0] else {
        panic!("not a tool call");
    };
    let ToolCallState::Completed(completed) = &tc.tool_call else {
        panic!("not completed");
    };
    assert!(completed.success);
    assert_converged(&client, &m).await;
}

/// Go passes a nil `tools.Runtime`; the port's handlers take one by
/// reference, so a runtime that offers nothing stands in.
struct NoRuntime;

#[async_trait::async_trait]
impl ruagent_core::tools::ToolRuntime for NoRuntime {}

#[tokio::test]
async fn move_chat_reorders_within_its_session() {
    let h = start_host(None);
    let (client, _) = h.host.connect(&[]).await;
    let main = create_session(&client).await;
    for uri in ["ahp-chat:/b", "ahp-chat:/c"] {
        client
            .request("createChat", json!({ "channel": SESSION_URI, "chat": uri }))
            .await
            .unwrap();
    }
    let session = || async {
        let result: SubscribeResult = client
            .request_into("subscribe", json!({ "channel": SESSION_URI }))
            .await
            .unwrap();
        session_snapshot(result)
    };
    let order = || async {
        session()
            .await
            .chats
            .iter()
            .map(|c| c.resource.clone())
            .collect::<Vec<_>>()
    };
    let do_move = |chat: String, after: Option<String>| {
        let client = &client;
        async move {
            client
                .request(
                    "moveChat",
                    json!({
                        "channel": chat,
                        "destination": { "kind": "session", "session": SESSION_URI, "after": after },
                    }),
                )
                .await
        }
    };

    do_move("ahp-chat:/c".into(), Some(main.clone()))
        .await
        .unwrap();
    assert_eq!(
        order().await,
        vec![main.clone(), "ahp-chat:/c".into(), "ahp-chat:/b".into()]
    );
    do_move("ahp-chat:/b".into(), None).await.unwrap();
    assert_eq!(
        order().await,
        vec![
            "ahp-chat:/b".into(),
            main.clone(),
            "ahp-chat:/c".to_string()
        ]
    );
    assert_eq!(
        rpc_code(do_move(main.clone(), None).await),
        ERROR_CODE_INVALID_PARAMS,
        "the default chat is not movable"
    );
    let err = client
        .request(
            "moveChat",
            json!({ "channel": "ahp-chat:/b", "destination": { "kind": "newSession" } }),
        )
        .await;
    assert_eq!(rpc_code(err), ERROR_CODE_INVALID_PARAMS);

    // Another default chat: movability follows.
    client
        .dispatch(
            SESSION_URI,
            StateAction::SessionDefaultChatChanged(SessionDefaultChatChangedAction {
                r#type: ActionType::SessionDefaultChatChanged,
                default_chat: Some("ahp-chat:/c".into()),
            }),
        )
        .await;
    let deadline = std::time::Instant::now() + super::harness::WAIT_TIMEOUT;
    loop {
        let movable: BTreeMap<String, bool> = session()
            .await
            .chats
            .iter()
            .map(|c| (c.resource.clone(), c.movable == Some(true)))
            .collect();
        if movable[&main] && !movable["ahp-chat:/c"] && movable["ahp-chat:/b"] {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "movability never followed"
        );
        tokio::time::sleep(super::harness::TICK).await;
    }
}
