//! Port of `pkg/ahphost/chats/elicitation.go`.

use std::collections::BTreeMap;
use std::sync::Arc;

use ruagent_core::Context;
use ruagent_runtime::runtime::{ElicitationAction, Event};

use super::runner::ChatRunner;
use super::state::lock;
use crate::ahphost::translate;
use crate::ahphost::types::{
    ActionType, ChatInputAnswer, ChatInputRequestedAction, ChatInputResponseKind, StateAction,
};

fn elicitation_id(e: &Event) -> String {
    match e {
        Event::ElicitationRequest { elicitation_id, .. } => elicitation_id.clone(),
        _ => String::new(),
    }
}

impl ChatRunner {
    /// Go `onElicitation`: turns an agent's question into an input request
    /// of the running turn. Questions no turn can show, and forms that ask
    /// for credentials, are declined.
    pub(crate) fn on_elicitation(self: &Arc<Self>, e: Event) {
        let translated = translate::input_request(&e);
        let running = {
            let mut inner = lock(&self.inner);
            let running = inner.active.is_some();
            if let (Ok((request, input)), true) = (&translated, running) {
                inner.inputs.insert(request.id.clone(), input.clone());
            }
            running
        };
        let request = match translated {
            Ok((request, _)) if running => request,
            _ => {
                let _ = self.chat.answer_elicitation(
                    &self.ctx,
                    &elicitation_id(&e),
                    ElicitationAction::Decline,
                    None,
                );
                return;
            }
        };
        self.publish(
            &self.uri,
            vec![StateAction::ChatInputRequested(ChatInputRequestedAction {
                r#type: ActionType::ChatInputRequested,
                request,
            })],
        );
    }

    /// Go `checkAnswer`: validates the answers that complete a request.
    pub(crate) fn check_answer(
        &self,
        request_id: &str,
        response: &ChatInputResponseKind,
        answers: &BTreeMap<String, ChatInputAnswer>,
    ) -> Result<(), String> {
        let input = lock(&self.inner).inputs.get(request_id).cloned();
        let Some(input) = input else {
            return Err("the agent no longer waits for this answer".to_string());
        };
        match response {
            ChatInputResponseKind::Accept => input
                .content(answers)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            ChatInputResponseKind::Decline | ChatInputResponseKind::Cancel => Ok(()),
            other => Err(format!("unknown response {:?}", other.as_wire())),
        }
    }

    /// Go `answer`: completes a request — its answers go back to the agent.
    pub(crate) fn answer(
        &self,
        ctx: &Context,
        request_id: &str,
        response: &ChatInputResponseKind,
        answers: &BTreeMap<String, ChatInputAnswer>,
    ) -> Result<(), String> {
        let input = lock(&self.inner).inputs.remove(request_id);
        let Some(input) = input else {
            return Err("the agent no longer waits for this answer".to_string());
        };
        let mut action = match response {
            ChatInputResponseKind::Accept => ElicitationAction::Accept,
            ChatInputResponseKind::Cancel => ElicitationAction::Cancel,
            _ => ElicitationAction::Decline,
        };
        let mut content = None;
        if *response == ChatInputResponseKind::Accept {
            match input.content(answers) {
                // Go's Content is nil for a URL elicitation (T-3).
                Ok(c) if input.has_form() => content = Some(c),
                Ok(_) => {}
                Err(_) => action = ElicitationAction::Decline,
            }
        }
        self.chat
            .answer_elicitation(ctx, &input.elicitation_id, action, content)
            .map_err(|e| e.to_string())
    }
}
