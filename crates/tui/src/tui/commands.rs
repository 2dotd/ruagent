//! Command-driven root handlers ported from `docker-agent/pkg/tui/handlers.go`:
//! agent `/commands`, MCP prompts, `/pause` and `/toolset-restart`.

use crate::components::notification;
use crate::core::cmd_handler;
use crate::dialog::common::dialog::OpenDialogMsg;
use crate::dialog::new_mcp_prompt_input_dialog;
use crate::messages::{
    AgentCommandMsg, MCPPromptMsg, OpenURLMsg, RestartToolsetMsg, SendMsg, ShowMCPPromptInputMsg,
    TogglePauseMsg,
};
use crate::service::PauseState;
use crate::tea::{self, Cmd, Model as _, Msg};
use ruagent_runtime::runtime::mcp::PromptInfo;

use super::model::AppModel;

impl AppModel {
    /// Handles command messages; gives other messages back.
    pub(crate) fn handle_command_msg(&mut self, msg: Msg) -> Result<Cmd, Msg> {
        if let Some(c) = msg.downcast_ref::<AgentCommandMsg>() {
            return Ok(self.handle_agent_command(&c.command));
        }
        if let Some(p) = msg.downcast_ref::<MCPPromptMsg>() {
            return Ok(self.handle_mcp_prompt(&p.prompt_name, &p.arguments));
        }
        let msg = match msg.downcast::<ShowMCPPromptInputMsg>() {
            Ok(show) => {
                let show = *show;
                let info = show
                    .prompt_info
                    .and_then(|i| (i as Box<dyn std::any::Any>).downcast::<PromptInfo>().ok());
                return Ok(match info {
                    Some(info) => cmd_handler(OpenDialogMsg {
                        model: new_mcp_prompt_input_dialog(&show.prompt_name, *info),
                        originating_event: None,
                    }),
                    None => notification::error_cmd("Invalid prompt info"),
                });
            }
            Err(m) => m,
        };
        if let Some(r) = msg.downcast_ref::<RestartToolsetMsg>() {
            return Ok(self.handle_restart_toolset(&r.name));
        }
        if msg.is::<TogglePauseMsg>() {
            return Ok(self.handle_toggle_pause());
        }
        Err(msg)
    }

    /// Go `handleAgentCommand`: URL commands open the browser; agent
    /// commands switch first and only send once the switch succeeded.
    fn handle_agent_command(&mut self, command: &str) -> Cmd {
        let ctx = self.ctx();
        let cmd = self.application.lookup_command(&ctx, command);
        if let Some(c) = cmd.as_ref().filter(|c| !c.url.is_empty()) {
            return cmd_handler(OpenURLMsg {
                url: self.expand_url_placeholders(&c.url),
            });
        }
        let resolved = self.application.resolve_command(&ctx, command);

        let mut cmds = Vec::new();
        if let Some(agent) = cmd.map(|c| c.agent).filter(|a| !a.is_empty()) {
            let current = self
                .active_tab()
                .map(|t| t.session_state.current_agent_name())
                .unwrap_or_default();
            if agent != current {
                if let Err(err) = self.application.switch_agent(&agent) {
                    // Never send the prompt to the wrong agent.
                    return notification::warning_cmd(format!("Failed to switch agent: {err}"));
                }
                if let Some(tab) = self.tabs.get(&self.active_tab_id) {
                    tab.session_state.set_current_agent_name(&agent);
                }
                cmds.push(notification::info_cmd(format!("Switched to agent {agent}")));
            }
        }
        if !resolved.is_empty() {
            cmds.push(self.update(tea::msg(SendMsg {
                content: resolved,
                bypass_queue: true,
                ..Default::default()
            })));
        }
        tea::batch(cmds)
    }

    /// Go `expandURLPlaceholders`: `{{session_id}}` → query-escaped ID.
    fn expand_url_placeholders(&self, url: &str) -> String {
        let session_id = self
            .application
            .session()
            .map(|s| s.read().unwrap().id.clone())
            .unwrap_or_default();
        expand_session_placeholder(url, &session_id)
    }

    /// Go `handleMCPPrompt`.
    fn handle_mcp_prompt(
        &mut self,
        name: &str,
        args: &std::collections::HashMap<String, String>,
    ) -> Cmd {
        match self.application.execute_mcp_prompt(&self.ctx(), name, args) {
            Err(err) => {
                notification::error_cmd(format!("Error executing MCP prompt '{name}': {err}"))
            }
            Ok(content) => self.update(tea::msg(SendMsg {
                content,
                ..Default::default()
            })),
        }
    }

    /// Go `handleRestartToolset`: the restart runs off the update loop.
    fn handle_restart_toolset(&mut self, name: &str) -> Cmd {
        if name.is_empty() {
            return notification::error_cmd("usage: /toolset-restart <name>");
        }
        let app = std::sync::Arc::clone(&self.application);
        let ctx = self.ctx();
        let notice = notification::info_cmd(format!("Restarting toolset {name:?}…"));
        let name = name.to_string();
        let restart = Cmd::from_fn(move || {
            let (text, kind) = match app.restart_toolset(&ctx, &name) {
                Err(err) => (
                    format!("Failed to restart {name:?}: {err}"),
                    notification::Type::Error,
                ),
                Ok(()) => (
                    format!("Toolset {name:?} restarted"),
                    notification::Type::Success,
                ),
            };
            Some(tea::msg(notification::ShowMsg { text, kind }))
        });
        tea::batch(vec![notice, restart])
    }

    /// Go `handleTogglePause`.
    fn handle_toggle_pause(&mut self) -> Cmd {
        let (paused, supported) = self.application.toggle_pause();
        let Some(tab) = self.tabs.get(&self.active_tab_id) else {
            return Cmd::none();
        };
        let state = std::sync::Arc::clone(&tab.session_state);
        let working = tab.chat_page.is_working();
        if !supported {
            return notification::info_cmd("Pause is not supported with remote runtimes");
        }
        if paused {
            if working {
                state.set_pause_state(PauseState::Pausing);
                return notification::info_cmd(
                    "Pausing after the current request — /pause again to resume",
                );
            }
            state.set_pause_state(PauseState::Paused);
            return tea::batch(vec![
                notification::info_cmd("Runtime paused — /pause again to resume"),
                self.relayout_active_tab(),
            ]);
        }
        state.set_pause_state(PauseState::None);
        tea::batch(vec![
            notification::success_cmd("Runtime resumed"),
            self.relayout_active_tab(),
        ])
    }
}

/// Go `expandSessionPlaceholder` (`url.QueryEscape` semantics).
pub(crate) fn expand_session_placeholder(url: &str, session_id: &str) -> String {
    if !url.contains("{{session_id}}") {
        return url.to_string();
    }
    let escaped: String = url::form_urlencoded::byte_serialize(session_id.as_bytes()).collect();
    url.replace("{{session_id}}", &escaped)
}
