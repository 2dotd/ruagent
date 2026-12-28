//! Ports of `user_prompt_test.go` and `userprompt_test.go`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ruagent_core::context::Context;
use ruagent_core::elicitation::{
    ElicitationAction, ElicitationHandler, ElicitParams, ElicitationResult,
};

use super::*;

fn args(message: &str) -> Args {
    Args {
        message: message.to_string(),
        title: String::new(),
        schema: None,
    }
}

fn result_with(action: ElicitationAction, content: BTreeMap<String, Value>) -> ElicitationResult {
    ElicitationResult { action, content }
}

/// Go `TestUserPromptTool_AcceptResponse`.
#[tokio::test]
async fn test_user_prompt_accept_response() {
    let ts = UserPromptToolSet::new();
    let seen = Arc::new(Mutex::new(String::new()));
    let seen_cell = seen.clone();
    let mut content = BTreeMap::new();
    content.insert("name".to_string(), json!("Alice"));
    ts.set_elicitation_handler(Some(Arc::new(move |_ctx: Context, req: ElicitParams| {
        *seen_cell.lock().unwrap() = req.message.clone();
        let content = content.clone();
        Box::pin(async move {
            Ok(result_with(ElicitationAction::Accept, content))
        })
    })));

    let result = user_prompt(&ts.handler, Context::background(), args("What is your name?"))
        .await
        .unwrap();
    assert!(!result.is_error);

    let response: Response = serde_json::from_str(&result.output).unwrap();
    assert_eq!(response.action, "accept");
    assert_eq!(response.content.unwrap()["name"], json!("Alice"));
    assert_eq!(*seen.lock().unwrap(), "What is your name?");
}

/// Go `TestUserPromptTool_DeclineResponse`.
#[tokio::test]
async fn test_user_prompt_decline_response() {
    let ts = UserPromptToolSet::new();
    ts.set_elicitation_handler(Some(Arc::new(
        |_ctx: Context, _req: ElicitParams| {
            Box::pin(async move {
                Ok(result_with(ElicitationAction::Decline, BTreeMap::new()))
            })
        },
    )));

    let result = user_prompt(&ts.handler, Context::background(), args("Do you want to proceed?"))
        .await
        .unwrap();
    assert!(result.is_error);

    let response: Response = serde_json::from_str(&result.output).unwrap();
    assert_eq!(response.action, "decline");
    assert!(response.content.is_none());
}

/// Go `TestUserPromptTool_CancelResponse`.
#[tokio::test]
async fn test_user_prompt_cancel_response() {
    let ts = UserPromptToolSet::new();
    ts.set_elicitation_handler(Some(Arc::new(
        |_ctx: Context, _req: ElicitParams| {
            Box::pin(async move {
                Ok(result_with(ElicitationAction::Cancel, BTreeMap::new()))
            })
        },
    )));

    let result = user_prompt(&ts.handler, Context::background(), args("Enter your API key"))
        .await
        .unwrap();
    assert!(result.is_error);

    let response: Response = serde_json::from_str(&result.output).unwrap();
    assert_eq!(response.action, "cancel");
}

/// Go `TestUserPromptTool_WithSchema`.
#[tokio::test]
async fn test_user_prompt_with_schema() {
    let ts = UserPromptToolSet::new();
    let received = Arc::new(Mutex::new(None));
    let received_cell = received.clone();
    let mut content = BTreeMap::new();
    content.insert("username".to_string(), json!("bob"));
    content.insert("remember".to_string(), json!(true));
    ts.set_elicitation_handler(Some(Arc::new(
        move |_ctx: Context, req: ElicitParams| {
            *received_cell.lock().unwrap() = req.requested_schema.clone();
            let content = content.clone();
            Box::pin(async move {
                Ok(result_with(ElicitationAction::Accept, content))
            })
        },
    )));

    let schema = json!({
        "type": "object",
        "properties": {
            "username": {"type": "string"},
            "remember": {"type": "boolean"}
        },
        "required": ["username"]
    });
    let result = user_prompt(
        &ts.handler,
        Context::background(),
        Args {
            message: "Login".into(),
            title: String::new(),
            schema: Some(schema),
        },
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    let received = received.lock().unwrap().clone().expect("schema received");
    assert_eq!(received["type"], json!("object"));

    let response: Response = serde_json::from_str(&result.output).unwrap();
    let content = response.content.unwrap();
    assert_eq!(content["username"], json!("bob"));
    assert_eq!(content["remember"], json!(true));
}

/// Go `TestUserPromptTool_NoHandler` (the `ResultError` branch of
/// `userPrompt`): unwired toolsets answer with the availability error.
#[tokio::test]
async fn test_user_prompt_without_handler() {
    let ts = UserPromptToolSet::new();
    let result = user_prompt(&ts.handler, Context::background(), args("hello"))
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(result
        .output
        .contains("user_prompt tool is not available in this context"));
}

/// Go `TestHandlerReplacementWhilePrompting`.
#[tokio::test]
async fn test_handler_replacement_while_prompting() {
    let ts = UserPromptToolSet::new();
    let handler: ElicitationHandler = Arc::new(|_ctx: Context, _req: ElicitParams| {
        Box::pin(async move {
            Ok(result_with(ElicitationAction::Decline, BTreeMap::new()))
        })
    });
    ts.set_elicitation_handler(Some(handler.clone()));

    let replacer = ts.handler.clone();
    let handler_for_replacer = handler.clone();
    let t1 = tokio::spawn(async move {
        for _ in 0..1000 {
            *replacer.write().unwrap() = Some(handler_for_replacer.clone());
        }
    });
    let prompter = ts.handler.clone();
    let t2 = tokio::spawn(async move {
        for _ in 0..1000 {
            let result = user_prompt(&prompter, Context::background(), args("question"))
                .await
                .unwrap();
            assert!(result.is_error);
            assert!(result.output.contains("\"action\":\"decline\""));
        }
    });
    t1.await.unwrap();
    t2.await.unwrap();
}

/// Go `TestHandlerIsCalledOutsideLock`: the handler runs after the read
/// guard is dropped, so it may replace (or clear) itself; the next call then
/// sees the availability error.
#[tokio::test]
async fn test_handler_called_outside_lock() {
    let ts = UserPromptToolSet::new();
    let cell = ts.handler.clone();
    ts.set_elicitation_handler(Some(Arc::new(move |_ctx: Context, _req: ElicitParams| {
        *cell.write().unwrap() = None;
        Box::pin(async move {
            Ok(result_with(ElicitationAction::Accept, BTreeMap::new()))
        })
    })));

    let result = user_prompt(&ts.handler, Context::background(), args("question"))
        .await
        .unwrap();
    assert!(!result.is_error);

    let result = user_prompt(&ts.handler, Context::background(), args("next question"))
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(result.output.contains("no elicitation handler"));
}
