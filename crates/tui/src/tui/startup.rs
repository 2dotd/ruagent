//! Port of `docker-agent/pkg/tui/startup.go` (plus the startup helpers of
//! `login.go`): command-line prompts run in order on their original tab,
//! and local `/commands` among them execute before the next prompt.

use crate::commands::Parser as CommandParser;
use crate::components::notification;
use crate::core::cmd_handler;
use crate::dialog::common::dialog::OpenDialogMsg;
use crate::dialog::{set_auth_discard_command, with_login_success_command};
use crate::messages::{
    ClearSessionMsg, MCPPromptMsg, OpenLoginDialogMsg, OpenLogoutDialogMsg, RoutedMsg,
    SendAttachmentMsg, SendMsg, StartupPromptsMsg,
};
use crate::page::chat;
use crate::tea::{self, Cmd, Model as _, Msg};

use super::model::AppModel;

/// Go `startupCommandMsg`.
pub(crate) struct StartupCommandMsg {
    session_id: String,
    command: Option<Msg>,
    prompts: Vec<String>,
}

/// Go `startupDialogMsg`.
pub(crate) struct StartupDialogMsg {
    pub(crate) session_id: String,
    pub(crate) count: usize,
    pub(crate) open: OpenDialogMsg,
}

/// Go `isStartupAuthCommand`.
pub(crate) fn is_startup_auth_command(input: &str) -> bool {
    let name = input.trim().split(' ').next().unwrap_or("");
    name == "/login" || name == "/logout"
}

fn startup_prompts(session_id: &str, prompts: Vec<String>) -> StartupPromptsMsg {
    StartupPromptsMsg {
        session_id: session_id.to_string(),
        prompts,
        first_attachment: None,
        err: None,
    }
}

/// Go `skippedStartupText`.
pub(crate) fn skipped_startup_text(count: usize) -> String {
    format!("Skipped {count} queued startup prompt(s).")
}

/// Go `skippedStartupPrompts`.
pub(crate) fn skipped_startup_prompts(count: usize) -> Cmd {
    if count == 0 {
        return Cmd::none();
    }
    notification::info_cmd(skipped_startup_text(count))
}

/// Go `startupError`.
fn startup_error(reason: &str, skipped: usize) -> Cmd {
    let mut reason = reason.to_string();
    if skipped > 0 {
        reason.push(' ');
        reason.push_str(&skipped_startup_text(skipped));
    }
    notification::error_cmd(reason)
}

/// Go `startupDialogCommand`: discards only the startup arguments; a later
/// editor send can still be waiting.
pub(crate) fn startup_dialog_command(cmd: Cmd, session_id: String, count: usize) -> Cmd {
    let discard = {
        let session_id = session_id.clone();
        move || {
            tea::sequence(vec![
                skipped_startup_prompts(count),
                cmd_handler(startup_prompts(&session_id, Vec::new())),
            ])
        }
    };
    if cmd.is_none() {
        return discard();
    }
    Cmd::new(async move {
        let finish = cmd_handler(startup_prompts(&session_id, Vec::new()));
        let Some(msg) = cmd.run().await else {
            return finish.run().await;
        };
        let msg = match msg.downcast::<OpenDialogMsg>() {
            Ok(open) => {
                let mut open = *open;
                set_auth_discard_command(open.model.as_mut(), discard());
                return Some(tea::msg(StartupDialogMsg {
                    session_id,
                    count,
                    open,
                }));
            }
            Err(msg) => msg,
        };
        let msg = match msg.downcast::<notification::ShowMsg>() {
            Ok(mut notice) if count > 0 => {
                notice.text.push(' ');
                notice.text.push_str(&skipped_startup_text(count));
                tea::msg(*notice)
            }
            Ok(notice) => tea::msg(*notice),
            Err(msg) => msg,
        };
        tea::sequence(vec![Cmd::new(async move { Some(msg) }), finish])
            .run()
            .await
    })
}

impl AppModel {
    fn active_session_id(&self) -> String {
        self.application
            .session()
            .map(|s| s.read().unwrap().id.clone())
            .unwrap_or_default()
    }

    /// Go `resolveStartupCommand`.
    pub(crate) fn resolve_startup_command(
        &mut self,
        input: &str,
        attachment: &str,
        queued: Vec<String>,
    ) -> Cmd {
        let input = input.trim();
        if !input.starts_with('/') {
            return Cmd::none();
        }
        let name = input.split(' ').next().unwrap_or("").to_string();
        let auth = is_startup_auth_command(input);
        if !attachment.is_empty() {
            if !auth {
                return Cmd::none();
            }
            return startup_error(
                &format!("--attach cannot be used when the first argument is {name}. Run {name} separately before sending a prompt with an attachment."),
                queued.len(),
            );
        }
        let parser = CommandParser::new(self.command_categories());
        let found = parser
            .lookup(input)
            .map(|(item, arg)| (item.message_only, item.execute.clone(), arg.to_string()));
        // /clear replaces the session that owns the rest of the batch.
        if !auth
            && found
                .as_ref()
                .map_or(true, |(mo, _, _)| *mo && name != "/clear")
        {
            return Cmd::none();
        }
        let session_id = self.active_session_id();
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            chat::reserve_startup_prompts(
                tab.chat_page.as_mut(),
                startup_prompts(&session_id, queued.clone()),
            );
        }
        let mut cmd = Cmd::none();
        if let Some((_, Some(exec), arg)) = &found {
            if !auth || !self.lean_mode {
                cmd = exec(arg);
            }
        }
        if cmd.is_none() {
            if auth {
                let notice =
                    notification::info_cmd(format!("{name} is unavailable in this session."));
                return startup_dialog_command(notice, session_id, queued.len());
            }
            return cmd_handler(startup_prompts(&session_id, queued));
        }
        Cmd::new(async move {
            let command = cmd.run().await;
            Some(tea::msg(StartupCommandMsg {
                session_id,
                command,
                prompts: queued,
            }))
        })
    }

    /// Go `handleStartupCommand`.
    pub(crate) fn handle_startup_command(&mut self, msg: StartupCommandMsg) -> Cmd {
        let session_id = msg.session_id.clone();
        let count = msg.prompts.len();
        let mut slot = Some(msg);
        let (deferred, cmd) = self.defer_startup_action(&session_id, count, || {
            tea::msg(slot.take().expect("startup command taken once"))
        });
        if deferred {
            return cmd;
        }
        let Some(msg) = slot else {
            return Cmd::none();
        };
        let prompts = msg.prompts;
        let command = msg.command;
        let next = startup_prompts(&session_id, prompts);
        let Some(command) = command else {
            self.release_active_startup_prompts();
            return cmd_handler(next);
        };
        let command = match command.downcast::<ClearSessionMsg>() {
            Ok(_) => {
                let cmd = self.handle_clear_session();
                let mut next = next;
                next.session_id = self.active_session_id();
                let resume = self.handle_startup_prompts(next);
                return tea::batch(vec![cmd, resume]);
            }
            Err(m) => m,
        };
        let command = match command.downcast::<OpenLoginDialogMsg>() {
            Ok(open) => {
                let after = cmd_handler(next);
                let cmd =
                    self.open_login_dialog(&open.provider, vec![with_login_success_command(after)]);
                return startup_dialog_command(cmd, session_id, count);
            }
            Err(m) => m,
        };
        let command = match command.downcast::<OpenLogoutDialogMsg>() {
            Ok(open) => {
                let after = cmd_handler(next);
                let cmd = self.open_logout_dialog(&open.provider, Some(after));
                return startup_dialog_command(cmd, session_id, count);
            }
            Err(m) => m,
        };
        if command.is::<SendMsg>() || command.is::<MCPPromptMsg>() {
            self.release_active_startup_prompts();
            let send = self.update(command);
            let resume = self.handle_startup_prompts(next);
            return tea::batch(vec![send, resume]);
        }
        // Let nested batches and sequences run before continuing.
        self.release_active_startup_prompts();
        tea::sequence(vec![
            Cmd::new(async move { Some(command) }),
            cmd_handler(next),
        ])
    }

    fn release_active_startup_prompts(&mut self) {
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            chat::release_startup_prompts(tab.chat_page.as_mut());
        }
    }

    /// Go `startupOwner`: the tab that owns `session_id`.
    pub(crate) fn startup_owner(&self, session_id: &str) -> Option<String> {
        if self.active_session_id() == session_id {
            return Some(self.active_tab_id.clone());
        }
        let id = self.find_tab_by_persisted_id(session_id);
        let tab = self.tabs.get(&id)?;
        if tab.pending_restore.is_some() {
            return None;
        }
        Some(id)
    }

    /// Go `deferStartupAction`: UI actions wait for their own tab.
    pub(crate) fn defer_startup_action(
        &mut self,
        session_id: &str,
        count: usize,
        action: impl FnOnce() -> Msg,
    ) -> (bool, Cmd) {
        let Some(owner) = self.startup_owner(session_id) else {
            return (true, skipped_startup_prompts(count));
        };
        let active = owner == self.active_tab_id;
        let Some(tab) = self.tabs.get_mut(&owner) else {
            return (true, skipped_startup_prompts(count));
        };
        if chat::startup_cancelled(tab.chat_page.as_ref()) {
            return (true, Cmd::none());
        }
        if !active {
            tab.pending_startup = Some(action());
            return (true, Cmd::none());
        }
        (false, Cmd::none())
    }

    /// Go `case startupDialogMsg`.
    pub(crate) fn handle_startup_dialog(&mut self, msg: StartupDialogMsg) -> Cmd {
        let StartupDialogMsg {
            session_id,
            count,
            open,
        } = msg;
        let mut open = Some(open);
        let sid = session_id.clone();
        let (deferred, cmd) = self.defer_startup_action(&session_id, count, || {
            tea::msg(StartupDialogMsg {
                session_id: sid,
                count,
                open: open.take().expect("open taken once"),
            })
        });
        if deferred {
            return cmd;
        }
        match open {
            Some(open) => self.update(tea::msg(open)),
            None => Cmd::none(),
        }
    }

    /// Go `handleStartupPrompts`.
    pub(crate) fn handle_startup_prompts(&mut self, mut msg: StartupPromptsMsg) -> Cmd {
        let Some(id) = self.startup_owner(&msg.session_id) else {
            return skipped_startup_prompts(msg.prompts.len());
        };
        let active = id == self.active_tab_id;
        let Some(tab) = self.tabs.get_mut(&id) else {
            return skipped_startup_prompts(msg.prompts.len());
        };
        if chat::startup_cancelled(tab.chat_page.as_ref()) {
            return Cmd::none();
        }
        if let Some(err) = &msg.err {
            let notice = startup_error(
                &format!("Could not prepare the first prompt: {err:?}."),
                msg.prompts.len(),
            );
            return tea::batch(vec![
                notice,
                chat::finish_startup_prompts(tab.chat_page.as_mut()),
            ]);
        }
        if msg.prompts.is_empty() {
            return chat::finish_startup_prompts(tab.chat_page.as_mut());
        }
        if chat::defer_startup_prompts(tab.chat_page.as_mut(), msg.clone()) {
            return Cmd::none();
        }
        let input = msg.prompts[0].clone();
        if !active && msg.first_attachment.is_none() && input.trim().starts_with('/') {
            chat::reserve_startup_prompts(tab.chat_page.as_mut(), msg.clone());
            tab.pending_startup = Some(tea::msg(msg));
            return Cmd::none();
        }
        msg.prompts.remove(0);
        let send: Msg = if let Some(att) = msg.first_attachment.take() {
            tea::msg(SendAttachmentMsg { content: Some(att) })
        } else {
            let local = self.resolve_startup_command(&input, "", msg.prompts.clone());
            if !local.is_none() {
                return local;
            }
            tea::msg(SendMsg {
                content: input,
                queue: true,
                ..Default::default()
            })
        };
        let cmd = self.handle_routed_msg(RoutedMsg {
            session_id: id.clone(),
            valid: None,
            scope: None,
            inner: send,
        });
        let Some(tab) = self.tabs.get_mut(&id) else {
            return cmd;
        };
        if msg.prompts.is_empty() {
            return tea::batch(vec![
                cmd,
                chat::finish_startup_prompts(tab.chat_page.as_mut()),
            ]);
        }
        if chat::defer_startup_prompts(tab.chat_page.as_mut(), msg.clone()) {
            return cmd;
        }
        // Immediate UI commands do not produce a stream completion event.
        chat::reserve_startup_prompts(tab.chat_page.as_mut(), msg.clone());
        tea::batch(vec![cmd, cmd_handler(msg)])
    }
}
