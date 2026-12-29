use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::AgentContext;
use ruagent_runtime::runtime::resume::ElicitationAction;
use ruagent_runtime::runtime::Event;
use serde_json::{json, Map, Value};

use crate::animation;
use crate::dialog::attention::new_attention_dialog_with_meta;
use crate::dialog::common::dialog::CloseDialogMsg;
use crate::dialog::max_iterations::MaxIterationsDialog;
use crate::tea::{Key, KeyPressMsg};

use super::ElicitationResponder;

#[derive(Debug, Clone, PartialEq, Eq)]
struct OAuthContextVal(&'static str);

#[derive(Default)]
struct RecordingState {
    calls: usize,
    action: Option<ElicitationAction>,
    id: String,
    cancelled: bool,
    value: Option<&'static str>,
}

#[derive(Default)]
struct RecordingElicitationResponder {
    state: Mutex<RecordingState>,
}

impl ElicitationResponder for RecordingElicitationResponder {
    fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        _content: Option<Map<String, Value>>,
        elicitation_id: &str,
    ) -> Result<(), String> {
        let mut s = self.state.lock().unwrap();
        s.calls += 1;
        s.action = Some(action);
        s.id = elicitation_id.to_string();
        s.cancelled = ctx.is_cancelled();
        s.value = ctx.value::<OAuthContextVal>().map(|v| v.0);
        Err("response failed".to_string())
    }
}

#[tokio::test]
async fn oauth_authorization_responder() {
    for (ch, expected_action) in [
        ('y', ElicitationAction::Accept),
        ('n', ElicitationAction::Decline),
    ] {
        let ctx = Context::background()
            .with_value(OAuthContextVal("retained"))
            .child();
        ctx.cancel.cancel();
        let responder = Arc::new(RecordingElicitationResponder::default());
        let ev = Event::ElicitationRequest {
            ctx: AgentContext::new(""),
            message: String::new(),
            mode: String::new(),
            schema: None,
            url: String::new(),
            elicitation_id: "request-1".to_string(),
            server_elicitation_id: String::new(),
        };
        let meta = BTreeMap::from([
            ("docker-agent/type".to_string(), json!("oauth_flow")),
            (
                "docker-agent/server_url".to_string(),
                json!("https://example.com"),
            ),
        ]);
        let mut d = new_attention_dialog_with_meta(
            &ctx,
            animation::Runtime::new(),
            Some(Arc::clone(&responder) as Arc<dyn ElicitationResponder>),
            None,
            &ev,
            Some(&meta),
            Vec::new(),
        )
        .expect("oauth dialog");

        let cmd = d.update(Box::new(KeyPressMsg(Key::rune(ch))));
        assert!(!cmd.is_none());

        {
            let s = responder.state.lock().unwrap();
            assert_eq!(s.calls, 1);
            assert_eq!(s.action, Some(expected_action));
            assert_eq!(s.id, "request-1");
            assert!(!s.cancelled);
            assert_eq!(s.value, Some("retained"));
        }

        let msg = cmd.run().await.expect("close msg");
        assert_eq!(
            msg.downcast_ref::<CloseDialogMsg>(),
            Some(&CloseDialogMsg {
                elicitation_id: "request-1".to_string(),
            })
        );
    }
}

#[test]
fn max_iterations_needs_no_application() {
    let ctx = Context::background();
    let ev = Event::MaxIterationsReached { max_iterations: 10 };
    let mut d = new_attention_dialog_with_meta(
        &ctx,
        animation::Runtime::new(),
        None,
        None,
        &ev,
        None,
        Vec::new(),
    )
    .expect("max iterations dialog");
    assert!(d.as_any_mut().is::<MaxIterationsDialog>());
    let cmd = d.update(Box::new(KeyPressMsg(Key::rune('y'))));
    assert!(!cmd.is_none());
}
