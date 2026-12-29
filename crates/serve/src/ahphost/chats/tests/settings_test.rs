//! Port of `pkg/ahphost/chats/settings_test.go`.

use base64::Engine;
use ruagent_core::chat::MessagePartType;
use ruagent_runtime::runtime::Event;
use ruagent_runtime::session::safety::SafetyPolicy;
use ruagent_tools::lifecycle::State;
use serde_json::json;

use super::harness::{eventually, rpc_code, SubEvent};
use super::host_test::*;
use crate::ahphost::types::{
    ActionType, ChatTurnStartedAction, CompletionsResult, CreateSessionParams, Customization,
    McpServerCustomization, McpServerState, Message, MessageAttachment, ModelSelection,
    SessionConfigChangedAction, SessionMcpServerStartRequestedAction, StateAction, SubscribeResult,
    ERROR_CODE_INVALID_PARAMS,
};
use crate::ahphost::wire;

fn echo_script() -> Option<Script> {
    script(|turn: FakeTurn| async move {
        turn.emit(Event::agent_choice(
            "root",
            "s",
            &format!("re: {}", turn.text),
            "",
        ));
    })
}

#[tokio::test]
async fn session_safety_setting() {
    let h = start_host(None);
    let (client, _) = h.host.connect(&[]).await;

    let err = client
        .request(
            "createSession",
            json!({ "channel": "ahp-session:/loose", "config": { "safety": "autonomous" } }),
        )
        .await;
    assert_eq!(
        rpc_code(err),
        ERROR_CODE_INVALID_PARAMS,
        "looser than the server allows"
    );

    create_session_with(
        &client,
        CreateSessionParams {
            channel: SESSION_URI.into(),
            config: [("safety".to_string(), json!("strict"))].into(),
            ..CreateSessionParams::default()
        },
    )
    .await;
    let (_, _, safety) = h.backend.chat(0).snapshot();
    assert_eq!(safety, SafetyPolicy::Strict);

    let (_, mut sub) = client.subscribe(SESSION_URI).await.unwrap();
    for policy in ["autonomous", "balanced"] {
        client
            .dispatch(
                SESSION_URI,
                StateAction::SessionConfigChanged(SessionConfigChangedAction {
                    r#type: ActionType::SessionConfigChanged,
                    config: [("safety".to_string(), json!(policy))].into(),
                    replace: None,
                }),
            )
            .await;
    }
    let (mut rejected, mut accepted) = (0, 0);
    while rejected + accepted < 2 {
        if let SubEvent::Action(env) = sub.expect("echo").await {
            if env.origin.is_some() {
                if env.rejection_reason.is_some() {
                    rejected += 1;
                } else {
                    accepted += 1;
                }
            }
        }
    }
    assert_eq!(rejected, 1);
    let backend = h.backend.clone();
    eventually(move || backend.chat(0).snapshot().2 == SafetyPolicy::Balanced).await;
}

/// Go `testPNG`: a 1x1 RGBA image, as `png.Encode` writes it.
fn test_png() -> Vec<u8> {
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVR4nGNgAAIAAAUAAXpeqz8AAAAASUVORK5CYII=";
    base64::engine::general_purpose::STANDARD
        .decode(PNG)
        .unwrap()
}

fn turn_started(turn_id: &str, message: Message) -> StateAction {
    StateAction::ChatTurnStarted(ChatTurnStartedAction {
        r#type: ActionType::ChatTurnStarted,
        turn_id: turn_id.into(),
        started_at: wire::timestamp(chrono::Utc::now()),
        message,
        ..ChatTurnStartedAction::default()
    })
}

fn attachment(v: serde_json::Value) -> MessageAttachment {
    serde_json::from_value(v).expect("attachment")
}

#[tokio::test]
async fn message_model_and_attachments() {
    let h = start_host(echo_script());
    let (client, _) = h.host.connect(&[]).await;
    let chat_uri = create_session(&client).await;
    let mut m = mirror_chat(&client, &chat_uri).await;
    start_turn(&client, &chat_uri, "t1", "first").await;
    m.until(turn_ended("t1")).await;

    let png_data = base64::engine::general_purpose::STANDARD.encode(test_png());
    let mut message = user_message("look");
    message.model = Some(ModelSelection {
        id: "smart".into(),
        ..ModelSelection::default()
    });
    message.attachments = vec![
        attachment(
            json!({ "type": "simple", "label": "note", "modelRepresentation": "remember the milk" }),
        ),
        attachment(
            json!({ "type": "embeddedResource", "label": "pixel.png", "contentType": "image/png", "data": png_data }),
        ),
        attachment(json!({ "type": "chat", "label": "earlier", "resource": chat_uri })),
    ];
    client
        .dispatch(&chat_uri, turn_started("t2", message))
        .await;
    m.until(turn_ended("t2")).await;

    let (prompts, models, _) = h.backend.chat(0).snapshot();
    assert_eq!(
        models,
        vec![String::new(), "smart".to_string()],
        "a turn without a selection runs on the agent's own model"
    );
    let prompt = &prompts[1].message;
    assert!(prompt.content.contains("remember the milk"));
    assert!(prompt.content.contains("User: first\nAssistant: re: first"));
    assert_eq!(prompt.multi_content.len(), 2);
    assert_eq!(
        prompt.multi_content[1].kind,
        Some(MessagePartType::Document)
    );

    // Unknown model, and a chat attachment to nothing: rejected.
    let mut unknown_model = user_message("x");
    unknown_model.model = Some(ModelSelection {
        id: "nope".into(),
        ..ModelSelection::default()
    });
    let mut gone = user_message("x");
    gone.attachments = vec![attachment(
        json!({ "type": "chat", "label": "x", "resource": "ahp-chat:/gone" }),
    )];
    for bad in [unknown_model, gone] {
        client.dispatch(&chat_uri, turn_started("bad", bad)).await;
    }
    m.until_with(|m| m.rejected.len() == 2).await;
}

#[tokio::test]
async fn mention_completions() {
    let h = start_host(None);
    let (client, _) = h.host.connect(&[]).await;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for name in ["src/main.go", "src/util.go", "README.md", ".git/config"] {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }
    let dir_str = dir.to_string_lossy().into_owned();
    let chat_uri = create_session_with(
        &client,
        CreateSessionParams {
            channel: SESSION_URI.into(),
            working_directories: vec![wire::file_uri(&dir_str)],
            ..CreateSessionParams::default()
        },
    )
    .await;

    let text = "look at @src/ma please";
    let result: CompletionsResult = client
        .request_into(
            "completions",
            json!({
                "channel": chat_uri, "kind": "userMessage", "text": text,
                "offset": "look at @src/ma".len(),
            }),
        )
        .await
        .unwrap();
    assert_eq!(result.items.len(), 1);
    let item = &result.items[0];
    assert_eq!(item.insert_text, "@src/main.go");
    let (start, end) = (
        item.range_start.unwrap() as usize,
        item.range_end.unwrap() as usize,
    );
    assert_eq!(&text[start..end], "@src/ma");
    let MessageAttachment::Resource(r) = &item.attachment else {
        panic!("not a resource attachment");
    };
    assert_eq!(
        r.uri,
        wire::file_uri(&dir.join("src").join("main.go").to_string_lossy())
    );

    let result: CompletionsResult = client
        .request_into(
            "completions",
            json!({ "channel": chat_uri, "kind": "userMessage", "text": "no mention", "offset": 3 }),
        )
        .await
        .unwrap();
    assert!(result.items.is_empty());
}

#[tokio::test]
async fn session_lists_mcp_servers() {
    let h = start_host(echo_script());
    let (client, _) = h.host.connect(&[]).await;
    let chat_uri = create_session(&client).await;
    let server = || async {
        let result: SubscribeResult = client
            .request_into("subscribe", json!({ "channel": SESSION_URI }))
            .await
            .unwrap();
        let customizations = session_snapshot(result).customizations;
        assert_eq!(customizations.len(), 1, "only MCP toolsets are servers");
        let Customization::McpServer(m) = customizations[0].clone() else {
            panic!("not an MCP server");
        };
        m
    };
    let state_of = |m: McpServerCustomization| m.state;
    assert!(matches!(
        state_of(server().await),
        McpServerState::Stopped(_)
    ));

    // The state is refreshed after a turn.
    h.backend.mu.lock().unwrap().mcp_state = State::READY;
    let mut m = mirror_chat(&client, &chat_uri).await;
    start_turn(&client, &chat_uri, "t1", "go").await;
    m.until(turn_ended("t1")).await;
    let deadline = std::time::Instant::now() + super::harness::WAIT_TIMEOUT;
    while !matches!(state_of(server().await), McpServerState::Ready(_)) {
        assert!(std::time::Instant::now() < deadline, "server never ready");
        tokio::time::sleep(super::harness::TICK).await;
    }

    client
        .dispatch(
            SESSION_URI,
            StateAction::SessionMcpServerStartRequested(SessionMcpServerStartRequestedAction {
                r#type: ActionType::SessionMcpServerStartRequested,
                id: "github".into(),
            }),
        )
        .await;
    let backend = h.backend.clone();
    eventually(move || backend.mu.lock().unwrap().restarts == vec!["github".to_string()]).await;
}
