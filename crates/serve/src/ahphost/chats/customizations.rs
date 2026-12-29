//! Port of `pkg/ahphost/chats/customizations.go`.

use std::{collections::HashMap, sync::atomic::Ordering, sync::Arc};

use ruagent_core::Context;
use ruagent_tools::lifecycle::State;
use ruagent_tools::status::ToolsetStatus;

use super::runner::ChatRunner;
use super::state::session_of;
use super::Chats;
use crate::ahphost::types::{
    ActionType, Customization, CustomizationType, ErrorInfo, McpServerCustomization,
    McpServerErrorState, McpServerReadyState, McpServerStartingState, McpServerState,
    McpServerStatus, McpServerStoppedState, SessionCustomizationsChangedAction,
    SessionMcpServerStateChangedAction, SessionState, StateAction, URI,
};

/// Go `errKeptServers`: why a session cannot stop or toggle its MCP servers.
pub(crate) const ERR_KEPT_SERVERS: &str =
    "this host keeps a session's MCP servers running: it only restarts them";

/// Go `mcpCustomizations`: lists an agent's MCP toolsets as MCP server
/// customizations, by toolset name.
pub(crate) fn mcp_customizations(provider: &str, statuses: &[ToolsetStatus]) -> Vec<Customization> {
    statuses
        .iter()
        .filter(|ts| ts.kind.contains("MCP"))
        .map(|ts| {
            Customization::McpServer(McpServerCustomization {
                id: ts.name.clone(),
                name: ts.name.clone(),
                r#type: CustomizationType::McpServer,
                uri: format!(
                    "docker-agent:/agents/{}/toolsets/{}",
                    path_escape(provider),
                    path_escape(&ts.name)
                ),
                state: mcp_state(ts),
                ..McpServerCustomization::default()
            })
        })
        .collect()
}

fn mcp_state(ts: &ToolsetStatus) -> McpServerState {
    match ts.state {
        State::STARTING | State::RESTARTING => McpServerState::Starting(McpServerStartingState {
            kind: McpServerStatus::Starting,
            ..Default::default()
        }),
        State::READY | State::DEGRADED => McpServerState::Ready(McpServerReadyState {
            kind: McpServerStatus::Ready,
            ..Default::default()
        }),
        State::FAILED => {
            let message = ts
                .last_error
                .as_ref()
                .map(|e| e.to_string())
                .unwrap_or_else(|| "the server failed".to_string());
            McpServerState::Error(McpServerErrorState {
                kind: McpServerStatus::Error,
                error: ErrorInfo {
                    error_type: "mcpServerFailed".into(),
                    message,
                    ..ErrorInfo::default()
                },
                ..Default::default()
            })
        }
        _ => McpServerState::Stopped(McpServerStoppedState {
            kind: McpServerStatus::Stopped,
            ..Default::default()
        }),
    }
}

/// Go `url.PathEscape`.
fn path_escape(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b'$' | b'&' | b'+' | b',' | b':' | b';' | b'=' | b'@' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

impl Chats {
    /// Go `refreshCustomizations`: publishes the state of a session's MCP
    /// servers — the whole list the first time, then the servers whose
    /// state changed. Every chat runs its own servers; the session shows
    /// its default chat's.
    pub(crate) fn refresh_customizations(&self, session: &URI) {
        let mut default_chat = URI::new();
        self.store.session_state(session, |_, s| {
            if let Some(d) = &s.default_chat {
                default_chat = d.clone();
            }
        });
        let Some(r) = self.runner(&default_chat) else {
            return;
        };
        // Encoded under the hub lock: reducers change the published states.
        let known = self.hub.r#do(|tx| {
            let s = session_of(tx, session)?;
            let listed = s.customizations_listed.load(Ordering::Acquire);
            let st = super::state::lock(&s.state);
            let published: HashMap<String, Vec<u8>> = published_states(&st);
            Some((st.provider.clone(), listed, published))
        });
        let Some((provider, listed, published)) = known else {
            return;
        };
        let next = mcp_customizations(&provider, &r.chat.toolsets());
        if !listed {
            self.hub.dispatch(
                session.clone(),
                StateAction::SessionCustomizationsChanged(SessionCustomizationsChangedAction {
                    r#type: ActionType::SessionCustomizationsChanged,
                    customizations: next,
                }),
            );
            return;
        }
        for c in next {
            let Customization::McpServer(m) = c else {
                continue;
            };
            let state = serde_json::to_vec(&m.state).unwrap_or_default();
            if published.get(&m.id) != Some(&state) {
                self.hub.dispatch(
                    session.clone(),
                    StateAction::SessionMcpServerStateChanged(SessionMcpServerStateChangedAction {
                        r#type: ActionType::SessionMcpServerStateChanged,
                        id: m.id,
                        state: m.state,
                        channel: None,
                    }),
                );
            }
        }
    }

    /// Go `restartMcpServer`: restarts an MCP server in every chat of a
    /// session, then publishes its state.
    pub(crate) fn restart_mcp_server(self: &Arc<Self>, ctx: Context, session: URI, name: String) {
        let runners = self.session_runners(&session);
        let cs = self.clone();
        tokio::spawn(async move {
            for r in runners {
                if let Err(e) = r.chat.restart_toolset(&ctx, &name).await {
                    tracing::warn!(session = %session, chat = %r.uri, server = %name, error = %e, "Failed to restart MCP server");
                }
            }
            cs.refresh_customizations(&session);
        });
    }

    /// Go `sessionRunners`: the runners of a session's chats.
    pub(crate) fn session_runners(&self, session: &URI) -> Vec<Arc<ChatRunner>> {
        self.inner()
            .runners
            .values()
            .filter(|r| &r.session == session)
            .cloned()
            .collect()
    }
}

fn published_states(s: &SessionState) -> HashMap<String, Vec<u8>> {
    s.customizations
        .iter()
        .filter_map(|c| match c {
            Customization::McpServer(m) => Some((
                m.id.clone(),
                serde_json::to_vec(&m.state).unwrap_or_default(),
            )),
            _ => None,
        })
        .collect()
}

/// Go `hasMcpServer`: reports whether a session lists an MCP server.
pub(crate) fn has_mcp_server(s: &SessionState, id: &str) -> bool {
    s.customizations
        .iter()
        .any(|c| matches!(c, Customization::McpServer(m) if m.id == id))
}
