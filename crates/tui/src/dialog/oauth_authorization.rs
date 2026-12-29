//! Port of `docker-agent/pkg/tui/dialog/oauth_authorization.go`.

use std::any::Any;
use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::resume::ElicitationAction;
use serde_json::{Map, Value};

use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{
    default_confirm_key_map, handle_confirm_keys, handle_quit, new_content, BaseDialog,
    ConfirmKeyMap,
};
use crate::dialog::common::dialog::{CloseDialogMsg, Dialog};
use crate::styles;
use crate::tea::{Cmd, KeyPressMsg, Msg, WindowSizeMsg};

/// Callback interface for resuming an elicitation request from OAuth dialog.
pub trait ElicitationResponder: Send + Sync {
    fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: Option<Map<String, Value>>,
        elicitation_id: &str,
    ) -> Result<(), String>;
}

pub(crate) struct OAuthAuthorizationDialog {
    base: BaseDialog,
    ctx: Context,
    server_url: String,
    elicitation_id: String,
    app: Arc<dyn ElicitationResponder>,
    key_map: ConfirmKeyMap,
}

/// Creates a new OAuth authorization confirmation dialog
/// (`NewOAuthAuthorizationDialog`).
pub fn new_oauth_authorization_dialog(
    ctx: &Context,
    server_url: &str,
    app: Arc<dyn ElicitationResponder>,
    elicitation_id: &str,
) -> Box<dyn Dialog> {
    Box::new(OAuthAuthorizationDialog {
        base: BaseDialog::new(),
        ctx: ctx.without_cancel(),
        server_url: server_url.to_string(),
        elicitation_id: elicitation_id.to_string(),
        app,
        key_map: default_confirm_key_map(),
    })
}

impl Sizeable for OAuthAuthorizationDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for OAuthAuthorizationDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.base.set_size(ws.width as i32, ws.height as i32);
        }
        if let Some(key) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(key);
            if !quit.is_none() {
                return quit;
            }
            let (handled, cmd) = handle_confirm_keys(
                key,
                &self.key_map,
                || {
                    let _ = self.app.resume_elicitation(
                        &self.ctx,
                        ElicitationAction::Accept,
                        None,
                        &self.elicitation_id,
                    );
                    Cmd::msg(CloseDialogMsg {
                        elicitation_id: self.elicitation_id.clone(),
                    })
                },
                || {
                    let _ = self.app.resume_elicitation(
                        &self.ctx,
                        ElicitationAction::Decline,
                        None,
                        &self.elicitation_id,
                    );
                    Cmd::msg(CloseDialogMsg {
                        elicitation_id: self.elicitation_id.clone(),
                    })
                },
            );
            if handled {
                return cmd;
            }
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let dialog_width = self.base.compute_dialog_width(60, 40, 90);
        let content_width = self.base.content_width(dialog_width, 2);

        let st = styles::current();
        let server_info = st
            .info_style
            .clone()
            .width(content_width.max(0) as usize)
            .render(&format!("Server: {} (remote)", self.server_url));
        let description = st
            .dialog_content_style
            .clone()
            .width(content_width.max(0) as usize)
            .render("This server requires OAuth authentication to access its tools. Your browser will open automatically to complete the authorization process.");
        let instructions = "After authorizing in your browser, return here and the agent will continue automatically.";

        let mut content = new_content(content_width);
        content
            .add_content(
                &st.dialog_title_info_style
                    .clone()
                    .width(content_width.max(0) as usize)
                    .render("\u{1F510} OAuth Authorization Required"),
            )
            .add_space()
            .add_content(&server_info)
            .add_space()
            .add_content(&description)
            .add_space()
            .add_help(instructions)
            .add_space();
        let keys: Vec<String> = ["Y", "authorize", "N", "decline"]
            .into_iter()
            .map(String::from)
            .collect();
        content.add_help_keys(&keys);

        st.dialog_warning_style
            .clone()
            .padding(&[1, 2])
            .width(dialog_width.max(0) as usize)
            .render(&content.build())
    }
}

impl Dialog for OAuthAuthorizationDialog {
    fn position(&mut self) -> (i32, i32) {
        let rendered = self.view();
        self.base.center_dialog(&rendered)
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
#[path = "oauth_authorization_test.rs"]
mod oauth_authorization_test;
