//! Port of `pkg/ahphost/chats/session_actions.go`.

use std::sync::Arc;

use super::chat_actions::refusal;
use super::customizations::{has_mcp_server, ERR_KEPT_SERVERS};
use super::sessionconfig::{resolve_session_values, Values};
use super::sessions::claim_active;
use super::state::{lock, SessionChannel};
use super::Chats;
use crate::ahphost::protocol::{server::ValidateFn, ActionKind, Channel, Rule, Server};
use crate::ahphost::types::{
    SessionActiveClientRemovedAction, SessionActiveClientSetAction, SessionConfigChangedAction,
    SessionCustomizationToggledAction, SessionDefaultChatChangedAction,
    SessionIsArchivedChangedAction, SessionIsReadChangedAction,
    SessionMcpServerBackgroundRequestedAction, SessionMcpServerStartRequestedAction,
    SessionMcpServerStopRequestedAction, SessionState, SessionTitleChangedAction, URI,
};

impl Chats {
    pub(crate) fn register_session_actions(self: &Arc<Self>, s: &Server) {
        session_action::<SessionTitleChangedAction>(s);
        session_action::<SessionIsReadChangedAction>(s);
        session_action::<SessionIsArchivedChangedAction>(s);

        let cs = self.clone();
        s.on_action(move |ctx, channel: URI, a: SessionActiveClientSetAction| {
            let claim = claim_active(ctx.client_id(), &a.active_client);
            let cs = cs.clone();
            Rule {
                validate: on_session(move |_| claim.clone()),
                effect: Some(Arc::new(move || cs.apply_session(&channel, &[]))),
            }
        });

        let cs = self.clone();
        s.on_action(
            move |ctx, channel: URI, a: SessionActiveClientRemovedAction| {
                let client_id = ctx.client_id().to_string();
                let cs = cs.clone();
                Rule {
                    validate: on_session(move |_| {
                        if a.client_id != client_id {
                            return Err("a client can only remove itself".into());
                        }
                        Ok(())
                    }),
                    effect: Some(Arc::new(move || cs.apply_session(&channel, &[]))),
                }
            },
        );

        let cs = self.clone();
        s.on_action(move |_ctx, channel: URI, a: SessionConfigChangedAction| {
            let checker = cs.clone();
            let cs = cs.clone();
            Rule {
                validate: on_session(move |s| {
                    let Some(config) = &s.config else {
                        return Err("this session has no settings".into());
                    };
                    let given = if a.replace == Some(true) {
                        a.config.clone()
                    } else {
                        merge_values(&config.values, &a.config)
                    };
                    resolve_session_values(checker.backend.safety(&s.provider), &given).map(|_| ())
                }),
                effect: Some(Arc::new(move || cs.apply_session(&channel, &[]))),
            }
        });

        let cs = self.clone();
        s.on_action(
            move |_ctx, channel: URI, a: SessionMcpServerStartRequestedAction| {
                let id = a.id.clone();
                let cs = cs.clone();
                Rule {
                    validate: on_session(move |s| {
                        if !has_mcp_server(s, &id) {
                            return Err("no such MCP server".into());
                        }
                        Ok(())
                    }),
                    effect: Some(Arc::new(move || {
                        cs.restart_mcp_server(cs.ctx.clone(), channel.clone(), a.id.clone())
                    })),
                }
            },
        );

        shared_servers::<SessionMcpServerStopRequestedAction>(s);
        shared_servers::<SessionMcpServerBackgroundRequestedAction>(s);
        shared_servers::<SessionCustomizationToggledAction>(s);

        s.on_action(
            |_ctx, _channel: URI, a: SessionDefaultChatChangedAction| Rule {
                validate: on_session(move |s| {
                    if let Some(chat) = &a.default_chat {
                        if !has_chat(s, chat) {
                            return Err("the chat is not in this session".into());
                        }
                    }
                    Ok(())
                }),
                effect: None,
            },
        );
    }
}

trait WireAction: ActionKind + serde::Serialize + serde::de::DeserializeOwned + Send + 'static {}
impl<A: ActionKind + serde::Serialize + serde::de::DeserializeOwned + Send + 'static> WireAction
    for A
{
}

/// Go `sessionAction`: accepts an action of type A on any session.
fn session_action<A: WireAction>(s: &Server) {
    s.on_action(|_ctx, _channel: URI, _a: A| Rule {
        validate: on_session(|_| Ok(())),
        effect: None,
    });
}

/// Go `sharedServers`: refuses an action of type A, which would stop or
/// toggle MCP servers every session shares.
fn shared_servers<A: WireAction>(s: &Server) {
    s.on_action(|_ctx, _channel: URI, _a: A| Rule {
        validate: on_session(|_| Err(ERR_KEPT_SERVERS.into())),
        effect: None,
    });
}

/// Go `onSession`: a Validate that runs on session channels only.
fn on_session(
    validate: impl Fn(&SessionState) -> Result<(), String> + Send + Sync + 'static,
) -> Option<Arc<ValidateFn>> {
    Some(Arc::new(move |ch: &dyn Channel| {
        let Some(s) = ch.as_any().and_then(|a| a.downcast_ref::<SessionChannel>()) else {
            return Err(refusal("not a session channel"));
        };
        let state = lock(&s.0.state);
        validate(&state).map_err(refusal)
    }))
}

/// Go `mergeValues`.
fn merge_values(base: &Values, changes: &Values) -> Values {
    let mut merged = base.clone();
    merged.extend(changes.iter().map(|(k, v)| (k.clone(), v.clone())));
    merged
}

fn has_chat(s: &SessionState, uri: &URI) -> bool {
    s.chats.iter().any(|c| &c.resource == uri)
}
