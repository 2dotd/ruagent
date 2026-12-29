//! Port of `pkg/ahphost/terminals/actions.go`: the client actions a
//! terminal channel accepts.

use std::sync::Arc;

use super::{Terminal, Terminals};
use crate::ahphost::protocol::{errorf, ActionKind, Channel, Ctx, Error, Rule, Server};
use crate::ahphost::types::{
    ActionType, TerminalClaimedAction, TerminalClearedAction, TerminalInputAction,
    TerminalLifecycleState, TerminalResizedAction, TerminalTitleChangedAction,
    ERROR_CODE_INVALID_PARAMS, URI,
};

impl ActionKind for TerminalInputAction {
    fn action_type() -> ActionType {
        ActionType::TerminalInput
    }
}

impl ActionKind for TerminalResizedAction {
    fn action_type() -> ActionType {
        ActionType::TerminalResized
    }
}

impl ActionKind for TerminalClaimedAction {
    fn action_type() -> ActionType {
        ActionType::TerminalClaimed
    }
}

impl ActionKind for TerminalTitleChangedAction {
    fn action_type() -> ActionType {
        ActionType::TerminalTitleChanged
    }
}

impl ActionKind for TerminalClearedAction {
    fn action_type() -> ActionType {
        ActionType::TerminalCleared
    }
}

impl Terminals {
    pub(super) fn register_actions(self: &Arc<Self>, s: &Server) {
        let m = self.clone();
        s.on_action(move |_ctx: Ctx, channel: URI, a: TerminalInputAction| Rule {
            validate: Some(m.on_terminal(|t| {
                let running = matches!(t.lock_state().lifecycle, TerminalLifecycleState::Running(_));
                if !running {
                    return Err(rejection("the terminal has exited"));
                }
                Ok(())
            })),
            effect: Some(m.with_terminal(channel.clone(), move |t| {
                if !t.type_in(a.data.clone().into_bytes()) {
                    tracing::debug!(terminal = %channel, "Terminal input dropped: the shell is not reading it");
                }
            })),
        });

        let m = self.clone();
        s.on_action(move |_ctx: Ctx, channel: URI, a: TerminalResizedAction| {
            let (cols, rows) = (a.cols, a.rows);
            Rule {
                validate: Some(m.on_terminal(move |_| {
                    if !valid_size(cols) || !valid_size(rows) {
                        return Err(rejection("invalid size"));
                    }
                    Ok(())
                })),
                effect: Some(m.with_terminal(channel.clone(), move |t| {
                    let Some(resize) = &t.resize else {
                        return;
                    };
                    if let Err(e) = resize(cols, rows) {
                        tracing::debug!(terminal = %channel, error = %e, "Terminal resize failed");
                    }
                })),
            }
        });

        let m = self.clone();
        s.on_action(move |ctx: Ctx, _channel: URI, a: TerminalClaimedAction| {
            // Checked before the hub lock: the claim names a chat of a session.
            let claim_err = m.check_claim(ctx.client_id(), &a.claim).err();
            Rule {
                validate: Some(m.on_terminal(move |_| match &claim_err {
                    Some(e) => Err(e.clone()),
                    None => Ok(()),
                })),
                effect: None,
            }
        });

        let m = self.clone();
        s.on_action(move |_: Ctx, _: URI, _: TerminalTitleChangedAction| Rule {
            validate: Some(m.on_terminal(accept)),
            effect: None,
        });

        let m = self.clone();
        s.on_action(move |_: Ctx, _: URI, _: TerminalClearedAction| Rule {
            validate: Some(m.on_terminal(accept)),
            effect: None,
        });
    }

    /// Go `onTerminal`: validate runs on the action's channel when it is a
    /// terminal.
    #[allow(clippy::type_complexity)]
    fn on_terminal(
        &self,
        validate: impl Fn(&Terminal) -> Result<(), Error> + Send + Sync + 'static,
    ) -> Arc<dyn Fn(&dyn Channel) -> Result<(), Error> + Send + Sync> {
        let registry = self.registry.clone();
        Arc::new(move |ch: &dyn Channel| match registry.terminal_of(ch) {
            Some(t) => validate(&t),
            None => Err(rejection("not a terminal channel")),
        })
    }

    /// Go `withTerminal`: runs effect on a terminal that is still open.
    fn with_terminal(
        self: &Arc<Self>,
        uri: URI,
        effect: impl Fn(&Arc<Terminal>) + Send + Sync + 'static,
    ) -> Arc<dyn Fn() + Send + Sync> {
        let m = Arc::downgrade(self);
        Arc::new(move || {
            if let Some(t) = m.upgrade().and_then(|m| m.terminal(&uri)) {
                effect(&t);
            }
        })
    }
}

fn accept(_: &Terminal) -> Result<(), Error> {
    Ok(())
}

/// A rule's refusal: clients see the message as the rejection reason (Go
/// returns a bare `errors.New`).
fn rejection(message: &str) -> Error {
    errorf(ERROR_CODE_INVALID_PARAMS, message)
}

/// Go `validSize`: a terminal dimension a pty takes.
pub(super) fn valid_size(n: i64) -> bool {
    n > 0 && n <= i64::from(u16::MAX)
}
