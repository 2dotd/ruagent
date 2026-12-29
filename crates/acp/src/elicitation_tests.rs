//! Key paths of the ACP elicitation bridge (Go elicitation_bridge_test.go):
//! capability gating, session-scoped wire shape, answer validation, local
//! declines. A child of `prompt_tests` to share its peer fixture.

use std::collections::BTreeMap;

use ruagent_tools::elicitation::{ElicitParams, ElicitationAction, ElicitationResult};

use super::*;
use crate::elicitation::{elicitation_handler, ELICITATION_SESSION_KEY};
use crate::sdk::types_gen::{
    ElicitationCapabilities, ElicitationFormCapabilities, ElicitationUrlCapabilities,
};

fn caps(form: bool, url: bool) -> Option<ElicitationCapabilities> {
    Some(ElicitationCapabilities {
        form: form.then(ElicitationFormCapabilities::default),
        url: url.then(ElicitationUrlCapabilities::default),
        ..Default::default()
    })
}

fn fixture() -> RunAgentFixture {
    RunAgentFixture::new(Arc::new(FakeRuntime {
        events: Vec::new(),
        on_run_stream: None,
        resume_calls: Mutex::new(Vec::new()),
    }))
}

fn form_request(message: &str) -> ElicitParams {
    ElicitParams {
        message: message.into(),
        requested_schema: Some(json!({
            "type": "object",
            "properties": {"name": {"type": "string", "maxLength": 5}},
            "required": ["name"],
        })),
        ..Default::default()
    }
}

/// Run one elicitation, answering the client request with `answer`.
async fn elicit(
    fx: &mut RunAgentFixture,
    caps: Option<ElicitationCapabilities>,
    req: ElicitParams,
    answer: Value,
) -> (ElicitationResult, Vec<Value>) {
    let handler = elicitation_handler(Some(Arc::downgrade(&fx._conn)), caps, TEST_SESSION_ID)
        .expect("handler");
    let task = tokio::spawn(async move { handler(Context::background(), req).await.unwrap() });
    let mut seen = Vec::new();
    loop {
        tokio::select! {
            line = fx.lines.recv() => {
                let msg: Value = serde_json::from_str(&line.expect("peer open")).unwrap();
                let Some(id) = msg.get("id") else { continue };
                seen.push(msg.clone());
                let response = json!({"jsonrpc": "2.0", "id": id, "result": answer});
                fx._peer_write.write_all(format!("{response}\n").as_bytes()).await.unwrap();
            }
            () = async { while !task.is_finished() { tokio::time::sleep(Duration::from_millis(5)).await; } } => {
                return (task.await.unwrap(), seen);
            }
        }
    }
}

/// Go `TestElicitationCapabilityGating`: no advertised mode, no handler.
#[test]
fn handler_requires_an_advertised_mode() {
    assert!(elicitation_handler(None, caps(true, true), "s").is_none());
    assert!(elicitation_handler(Some(Weak::new()), None, "s").is_none());
    assert!(elicitation_handler(Some(Weak::new()), caps(false, false), "s").is_none());
    assert!(elicitation_handler(Some(Weak::new()), caps(true, false), "s").is_some());
}

/// The form request carries a top-level `sessionId` and never the internal
/// scope key; a valid answer is accepted with its content.
#[tokio::test]
async fn form_request_is_session_scoped_and_validated() {
    let mut fx = fixture();
    let (result, seen) = elicit(
        &mut fx,
        caps(true, false),
        form_request("Your name?"),
        json!({"action": "accept", "content": {"name": "Ada"}}),
    )
    .await;
    assert_eq!(result.action, ElicitationAction::Accept);
    assert_eq!(
        result.content,
        BTreeMap::from([("name".to_string(), json!("Ada"))])
    );
    assert_eq!(seen.len(), 1);
    let params = &seen[0]["params"];
    assert_eq!(seen[0]["method"], "elicitation/create");
    assert_eq!(params["sessionId"], TEST_SESSION_ID);
    assert_eq!(params["mode"], "form");
    assert_eq!(params["requestedSchema"]["type"], "object");
    assert!(!seen[0].to_string().contains(ELICITATION_SESSION_KEY));

    // An answer that violates the schema becomes a decline.
    let (result, _) = elicit(
        &mut fx,
        caps(true, false),
        form_request("Your name?"),
        json!({"action": "accept", "content": {"name": "too long name"}}),
    )
    .await;
    assert_eq!(result.action, ElicitationAction::Decline);
}

/// Credential prompts, unsupported modes and reserved metadata are declined
/// without contacting the client.
#[tokio::test]
async fn unsafe_requests_are_declined_locally() {
    let mut fx = fixture();
    let reserved = ElicitParams {
        meta: Some(json!({ELICITATION_SESSION_KEY: "other"})),
        ..form_request("Your name?")
    };
    let url_without_cap = ElicitParams {
        message: "Open".into(),
        url: Some("https://example.com".into()),
        ..Default::default()
    };
    for (label, req) in [
        ("credential", form_request("Enter your password")),
        ("reserved meta", reserved),
        ("url not advertised", url_without_cap),
    ] {
        let (result, seen) = elicit(&mut fx, caps(true, false), req, json!({})).await;
        assert_eq!(result.action, ElicitationAction::Decline, "{label}");
        assert!(seen.is_empty(), "{label}");
    }
}

/// URL mode gets a fresh elicitation ID; accepted content is dropped.
#[tokio::test]
async fn url_mode_drops_content() {
    let mut fx = fixture();
    let req = ElicitParams {
        message: "Open the page".into(),
        url: Some("https://example.com/auth".into()),
        ..Default::default()
    };
    let (result, seen) = elicit(
        &mut fx,
        caps(false, true),
        req,
        json!({"action": "accept", "content": {"leak": true}}),
    )
    .await;
    assert_eq!(result.action, ElicitationAction::Accept);
    assert!(result.content.is_empty());
    let params = &seen[0]["params"];
    assert_eq!(params["mode"], "url");
    assert!(params["elicitationId"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));
}
