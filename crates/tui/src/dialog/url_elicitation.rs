//! Port of `docker-agent/pkg/tui/dialog/url_elicitation.go`.

use std::any::Any;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::resume::ElicitationAction;
use serde_json::Map;

use crate::bubbles::key::{self, Binding};
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{
    close_with_elicitation_response, default_confirm_key_map, handle_quit, new_content, BaseDialog,
    ConfirmKeyMap,
};
use crate::dialog::common::dialog::Dialog;
use crate::styles;
use crate::tea::{Cmd, KeyPressMsg, MouseClickMsg, Msg, WindowSizeMsg};

/// Handles URL-based MCP elicitation requests (`URLElicitationDialog`).
pub struct UrlElicitationDialog {
    base: BaseDialog,
    ctx: Context,
    pub(crate) message: String,
    pub(crate) url: String,
    elicitation_id: String,
    key_map: ConfirmKeyMap,
    escape: Binding,
    pub(crate) open_browser: Binding,
}

/// Creates a new URL elicitation dialog (`NewURLElicitationDialog`).
pub fn new_url_elicitation_dialog(
    ctx: &Context,
    message: &str,
    url: &str,
    elicitation_id: &str,
) -> Box<dyn Dialog> {
    Box::new(UrlElicitationDialog::new_inner(
        ctx,
        message,
        url,
        elicitation_id,
    ))
}

impl UrlElicitationDialog {
    pub(crate) fn new_inner(ctx: &Context, message: &str, url: &str, elicitation_id: &str) -> Self {
        Self {
            base: BaseDialog::new(),
            ctx: ctx.without_cancel(),
            message: message.to_string(),
            url: url.to_string(),
            elicitation_id: elicitation_id.to_string(),
            key_map: default_confirm_key_map(),
            escape: Binding::new().with_keys(&["esc"]),
            open_browser: Binding::new().with_keys(&["o"]).with_help("o", "open"),
        }
    }

    fn respond(&self, action: ElicitationAction) -> Cmd {
        close_with_elicitation_response(action, Map::new(), &self.elicitation_id)
    }

    fn open_url_in_browser(&self) -> Cmd {
        let url = self.url.clone();
        let _ctx = self.ctx.clone();
        Cmd::from_fn(move || {
            if url.is_empty() {
                return None;
            }
            if let Err(err) = open_browser(&url) {
                tracing::error!(url = %url, error = %err, "Failed to open URL in browser");
            }
            None
        })
    }
}

fn open_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = "xdg-open";
    #[cfg(windows)]
    let cmd = "cmd";

    #[cfg(not(windows))]
    {
        std::process::Command::new(cmd).arg(url).spawn()?;
    }
    #[cfg(windows)]
    {
        std::process::Command::new(cmd)
            .args(["/C", "start", "", url])
            .spawn()?;
    }
    Ok(())
}

impl Sizeable for UrlElicitationDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for UrlElicitationDialog {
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
            if key::matches(key, &[&self.key_map.yes]) {
                return self.respond(ElicitationAction::Accept);
            }
            if key::matches(key, &[&self.key_map.no]) {
                return self.respond(ElicitationAction::Decline);
            }
            if key::matches(key, &[&self.escape]) {
                return self.respond(ElicitationAction::Cancel);
            }
            if key::matches(key, &[&self.open_browser]) {
                return self.open_url_in_browser();
            }
        }
        if msg.is::<MouseClickMsg>() && !self.url.is_empty() {
            return self.open_url_in_browser();
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let dialog_width = self.base.compute_dialog_width(70, 50, 90);
        let content_width = self.base.content_width(dialog_width, 2);

        let st = styles::current();
        let mut content = new_content(content_width);
        content.add_title("MCP Server Request");
        content.add_separator();

        content.add_content(
            &st.dialog_content_style
                .clone()
                .width(content_width.max(0) as usize)
                .render(&self.message),
        );
        content.add_space();

        if !self.url.is_empty() {
            content.add_content(
                &st.dialog_content_style
                    .clone()
                    .foreground(st.text_muted)
                    .render("Please visit:"),
            );
            content.add_content(
                &st.info_style
                    .clone()
                    .width(content_width.max(0) as usize)
                    .render(&self.url),
            );
            content.add_space();
        }

        content.add_help("Press Y when you have completed the action, or N to decline.");
        content.add_space();
        let keys: Vec<String> = ["Y", "confirm", "N", "decline", "o", "open", "esc", "cancel"]
            .into_iter()
            .map(String::from)
            .collect();
        content.add_help_keys(&keys);

        st.dialog_style
            .clone()
            .width(dialog_width.max(0) as usize)
            .render(&content.build())
    }
}

impl Dialog for UrlElicitationDialog {
    fn position(&mut self) -> (i32, i32) {
        let rendered = self.view();
        self.base.center_dialog(&rendered)
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
#[path = "url_elicitation_test.rs"]
mod url_elicitation_test;
