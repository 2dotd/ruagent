//! Port of `docker-agent/pkg/tui/dialog/attention.go`.

use std::collections::BTreeMap;
use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::Event;
use serde_json::Value;

use crate::animation;
use crate::components::transcript::TranscriptOption;
use crate::dialog::common::dialog::Dialog;
use crate::dialog::elicitation::new_elicitation_dialog;
use crate::dialog::max_iterations::new_max_iterations_dialog;
use crate::dialog::oauth_authorization::{new_oauth_authorization_dialog, ElicitationResponder};
use crate::dialog::toolconfirmation::{
    new_tool_confirmation_dialog, ConfirmationSessionState, ToolCallConfirmationEvent,
};
use crate::dialog::url_elicitation::new_url_elicitation_dialog;

/// Builds an attention prompt without opening it or running its `init` command
/// (`NewAttentionDialog`).
pub fn new_attention_dialog(
    ctx: &Context,
    ar: Arc<animation::Runtime>,
    application: Option<Arc<dyn ElicitationResponder>>,
    state: Option<Arc<dyn ConfirmationSessionState>>,
    event: &Event,
    opts: Vec<TranscriptOption>,
) -> Option<Box<dyn Dialog>> {
    new_attention_dialog_with_meta(ctx, ar, application, state, event, None, opts)
}

/// Like [`new_attention_dialog`], with optional elicitation metadata (until
/// `Event::ElicitationRequest` carries `meta`).
pub fn new_attention_dialog_with_meta(
    ctx: &Context,
    ar: Arc<animation::Runtime>,
    application: Option<Arc<dyn ElicitationResponder>>,
    state: Option<Arc<dyn ConfirmationSessionState>>,
    event: &Event,
    meta: Option<&BTreeMap<String, Value>>,
    opts: Vec<TranscriptOption>,
) -> Option<Box<dyn Dialog>> {
    if let Some(tc) = ToolCallConfirmationEvent::from_runtime_event(event) {
        let state = state?;
        return Some(new_tool_confirmation_dialog(ar, tc, state, opts));
    }
    match event {
        Event::MaxIterationsReached { max_iterations } => {
            Some(new_max_iterations_dialog(*max_iterations))
        }
        Event::ElicitationRequest {
            message,
            mode,
            schema,
            url,
            elicitation_id,
            ..
        } => {
            if let Some(m) = meta {
                if m.get("docker-agent/type").and_then(Value::as_str) == Some("oauth_flow") {
                    let server_url = m
                        .get("docker-agent/server_url")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let app = application?;
                    return Some(new_oauth_authorization_dialog(
                        ctx,
                        server_url,
                        app,
                        elicitation_id,
                    ));
                }
            }
            if mode == "url" {
                return Some(new_url_elicitation_dialog(
                    ctx,
                    message,
                    url,
                    elicitation_id,
                ));
            }
            Some(new_elicitation_dialog(
                message,
                schema.as_ref(),
                meta,
                elicitation_id,
            ))
        }
        _ => None,
    }
}
