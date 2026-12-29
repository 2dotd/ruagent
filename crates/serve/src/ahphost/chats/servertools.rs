//! Port of `pkg/ahphost/chats/servertools.go`.

use ruagent_core::tools::Tool;
use ruagent_core::Context;

use super::Chats;
use crate::ahphost::types::{
    ActionType, SessionServerToolsChangedAction, StateAction, ToolAnnotations, ToolDefinition, URI,
};

impl Chats {
    /// Go `publishServerTools`: lists, on the session, the tools its agent
    /// may call.
    pub(crate) async fn publish_server_tools(
        &self,
        ctx: &Context,
        session_uri: &URI,
        chat_uri: &URI,
    ) {
        let Some(r) = self.runner(chat_uri) else {
            return;
        };
        let agent_tools = match r.chat.tools(ctx).await {
            Ok(tools) => tools,
            Err(e) => {
                tracing::warn!(session = %session_uri, error = %e, "Failed to list the agent's tools");
                return;
            }
        };
        // Published only while the chat is the session's: it may be
        // replaced while its tools load.
        r.publish(
            session_uri,
            vec![StateAction::SessionServerToolsChanged(
                SessionServerToolsChangedAction {
                    r#type: ActionType::SessionServerToolsChanged,
                    tools: tool_definitions(&agent_tools),
                },
            )],
        );
    }
}

/// Go `toolDefinitions`.
pub(crate) fn tool_definitions(agent_tools: &[Tool]) -> Vec<ToolDefinition> {
    agent_tools
        .iter()
        .map(|t| {
            let mut def = ToolDefinition {
                name: t.name.clone(),
                ..ToolDefinition::default()
            };
            let title = t.display_name();
            if !title.is_empty() && title != t.name {
                def.title = Some(title);
            }
            if !t.description.is_empty() {
                def.description = Some(t.description.clone());
            }
            // Go marshals a nil `any` as null only when set; the port's
            // parameters are a Value, Null meaning unset.
            if !t.parameters.is_null() {
                def.input_schema = Some(t.parameters.clone());
            }
            // MCP annotations, which AHP shares.
            if let Ok(raw) = serde_json::to_value(&t.annotations) {
                if let Ok(annotations) = serde_json::from_value::<ToolAnnotations>(raw) {
                    def.annotations = Some(annotations);
                }
            }
            def
        })
        .collect()
}
