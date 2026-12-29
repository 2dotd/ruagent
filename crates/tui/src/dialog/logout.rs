//! Port of `docker-agent/pkg/tui/dialog/logout.go`.

use std::any::Any;
use std::time::{Duration, SystemTime};

use ruagent_core::context::Context;

use crate::animation;
use crate::ansi;
use crate::bubbles::key::{self, Binding};
use crate::clipboard;
use crate::components::notification;
use crate::components::scrollview;
use crate::core::cmd_handler;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{
    center_position, handle_quit, help_keys_width, render_help_keys, render_separator,
    render_title, BaseDialog,
};
use crate::dialog::common::dialog::{Broadcastable, Dialog};
use crate::dialog::dialog::CloseLogoutDialogMsg;
use crate::dialog::login::{
    footer_rows, sanitize_terminal_text, AuthError, LoginProvider, LoginStatus,
    LOGIN_SPINNER_FRAME_DURATION,
};
use crate::lipgloss::{self, Position};
use crate::styles;
use crate::tea::{self, Cmd, KeyPressMsg, Msg, WindowSizeMsg};

const LOGOUT_DIALOG_WIDTH_PERCENT: i32 = 75;
const LOGOUT_DIALOG_MIN_WIDTH: i32 = 52;
const LOGOUT_DIALOG_MAX_WIDTH: i32 = 92;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogoutStep {
    Confirm,
    Removing,
    Success,
    Error,
}

#[derive(Clone)]
pub(crate) struct LogoutStatusLoadedMsg {
    owner: usize,
    seq: usize,
    status: LoginStatus,
}

impl Broadcastable for LogoutStatusLoadedMsg {
    fn broadcast_to_dialogs(&self) {}
}

#[derive(Clone)]
pub(crate) struct LogoutCompletedMsg {
    pub(crate) owner: usize,
    pub(crate) seq: usize,
    pub(crate) removed: bool,
    pub(crate) err: Option<AuthError>,
}

impl Broadcastable for LogoutCompletedMsg {
    fn broadcast_to_dialogs(&self) {}
}

#[derive(Clone)]
pub(crate) struct LogoutTickMsg {
    pub(crate) owner: usize,
}

impl Broadcastable for LogoutTickMsg {
    fn broadcast_to_dialogs(&self) {}
}

struct LogoutDialogKeys {
    close: Binding,
    enter: Binding,
    yes: Binding,
    no: Binding,
    retry: Binding,
    copy: Binding,
}

fn logout_dialog_keys() -> LogoutDialogKeys {
    LogoutDialogKeys {
        close: Binding::new().with_keys(&["esc"]),
        enter: Binding::new().with_keys(&["enter"]),
        yes: Binding::new().with_keys(&["y", "Y"]),
        no: Binding::new().with_keys(&["n", "N"]),
        retry: Binding::new().with_keys(&["r"]),
        copy: Binding::new().with_keys(&["c"]),
    }
}

/// Customizes a sign-out dialog (`LogoutDialogOption`).
pub type LogoutDialogOption = Box<dyn FnOnce(&mut LogoutDialog)>;

/// Runs `cmd` after the user dismisses a successful logout.
pub fn with_logout_success_command(cmd: Cmd) -> LogoutDialogOption {
    Box::new(move |d| {
        d.on_success = Some(cmd);
    })
}

/// Reports whether `d` is the `/logout` dialog (`IsLogoutDialog`).
pub fn is_logout_dialog(d: &mut dyn Dialog) -> bool {
    d.is_logout_dialog()
}

/// Interactive `/logout` modal (`logoutDialog`).
pub struct LogoutDialog {
    base: BaseDialog,
    ctx: Context,
    provider: LoginProvider,
    pub(crate) step: LogoutStep,
    pub(crate) status: LoginStatus,
    pub(crate) status_loading: bool,
    verify_on_close: bool,
    status_seq: usize,
    pub(crate) logout_seq: usize,
    cancel: Option<Context>,
    pub(crate) closed: bool,
    pub(crate) cancelling: bool,
    started_at: SystemTime,
    pub(crate) frame: usize,
    removed: bool,
    stale_notice: String,
    err: Option<AuthError>,
    pub(crate) scrollview: scrollview::Model,
    pub(crate) now: Box<dyn Fn() -> SystemTime + Send>,
    on_success: Option<Cmd>,
    pub(crate) on_discard: Option<Cmd>,
    keys: LogoutDialogKeys,
}

/// Creates the `/logout` modal for `provider` (`NewLogoutDialog`).
pub fn new_logout_dialog(
    ctx: Context,
    provider: LoginProvider,
    opts: Vec<LogoutDialogOption>,
) -> Box<dyn Dialog> {
    let status_loading = provider.status.is_some();
    let mut d = LogoutDialog {
        base: BaseDialog::new(),
        ctx,
        provider,
        step: LogoutStep::Confirm,
        status: LoginStatus::default(),
        status_loading,
        verify_on_close: false,
        status_seq: 0,
        logout_seq: 0,
        cancel: None,
        closed: false,
        cancelling: false,
        started_at: SystemTime::now(),
        frame: 0,
        removed: false,
        stale_notice: String::new(),
        err: None,
        scrollview: scrollview::Model::new()
            .with_key_map(Some(scrollview::read_only_scroll_key_map()))
            .with_reserve_scrollbar_space(true)
            .with_wheel_step(1),
        now: Box::new(SystemTime::now),
        on_success: None,
        on_discard: None,
        keys: logout_dialog_keys(),
    };
    for opt in opts {
        opt(&mut d);
    }
    Box::new(d)
}

impl LogoutDialog {
    fn owner_id(&self) -> usize {
        self as *const Self as usize
    }

    fn close_self_cmd(&self) -> Cmd {
        cmd_handler(CloseLogoutDialogMsg {
            owner: self.owner_id(),
        })
    }

    fn close_after_result(&mut self) -> Cmd {
        if self.on_success.is_some() && self.provider.status.is_some() && !self.status.unreadable {
            self.verify_on_close = true;
            return self.start_status_load();
        }
        self.close_inner();
        let close = self.close_self_cmd();
        match self.on_discard.take() {
            Some(d) => tea::sequence(vec![close, d]),
            None => close,
        }
    }

    pub(crate) fn close_inner(&mut self) {
        self.closed = true;
        self.status_seq += 1;
        self.status_loading = false;
        self.cancel_active();
    }

    fn cancel_active(&mut self) {
        self.logout_seq += 1;
        if let Some(c) = self.cancel.take() {
            c.cancel.cancel();
        }
        self.cancelling = false;
    }

    fn provider_name(&self) -> &str {
        if self.provider.name.is_empty() {
            "Provider"
        } else {
            &self.provider.name
        }
    }

    fn dialog_title(&self) -> String {
        if self.provider.name.is_empty() {
            "Sign Out".to_string()
        } else {
            format!("Sign Out — {}", self.provider.name)
        }
    }

    fn has_removable_credentials(&self) -> bool {
        !self.status.unreadable
            && (self.status.signed_in || self.status.corrupt || self.status.has_stored_file)
    }

    fn start_status_load(&mut self) -> Cmd {
        if self.closed {
            return Cmd::none();
        }
        self.status_seq += 1;
        self.scrollview.set_scroll_offset(0);
        let Some(status_fn) = self.provider.status.clone() else {
            self.status = LoginStatus::default();
            self.status_loading = false;
            return Cmd::none();
        };

        self.status_loading = true;
        self.started_at = (self.now)();
        self.frame = 0;
        let seq = self.status_seq;
        let owner = self.owner_id();

        let load_cmd = Cmd::new(async move {
            let status = tokio::task::spawn_blocking(move || status_fn())
                .await
                .unwrap_or_default();
            Some(crate::tea::msg(LogoutStatusLoadedMsg {
                owner,
                seq,
                status,
            }))
        });
        tea::batch(vec![load_cmd, self.tick()])
    }

    fn start_logout(&mut self) -> Cmd {
        if self.closed {
            return Cmd::none();
        }
        self.status_seq += 1;
        self.status_loading = false;
        self.cancel_active();
        self.err = None;
        self.removed = false;
        self.stale_notice.clear();
        self.scrollview.set_scroll_offset(0);

        let Some(logout_fn) = self.provider.logout.clone() else {
            self.step = LogoutStep::Error;
            self.err = Some(AuthError::Other(format!(
                "sign-out is not configured for provider {:?}",
                self.provider_name()
            )));
            return Cmd::none();
        };

        let expected = self.status.fingerprint.clone();
        self.step = LogoutStep::Removing;
        self.started_at = (self.now)();
        self.frame = 0;
        let seq = self.logout_seq;
        let logout_ctx = self.ctx.child();
        self.cancel = Some(logout_ctx.clone());
        let owner = self.owner_id();

        let remove_cmd = Cmd::new(async move {
            let res = tokio::task::spawn_blocking(move || logout_fn(&logout_ctx, expected)).await;
            let (removed, err) = match res {
                Ok(Ok(r)) => (r, None),
                Ok(Err(e)) => (false, Some(e)),
                Err(_) => (false, Some(AuthError::Canceled)),
            };
            Some(crate::tea::msg(LogoutCompletedMsg {
                owner,
                seq,
                removed,
                err,
            }))
        });
        tea::batch(vec![remove_cmd, self.tick()])
    }

    fn tick(&self) -> Cmd {
        let owner = self.owner_id();
        tea::tick(LOGIN_SPINNER_FRAME_DURATION, move |_| {
            crate::tea::msg(LogoutTickMsg { owner })
        })
    }

    fn handle_key(&mut self, msg: &KeyPressMsg) -> Cmd {
        match self.step {
            LogoutStep::Confirm => {
                if key::matches(msg, &[&self.keys.copy]) && self.can_copy_path() {
                    return clipboard::copy_text_to_clipboard(&self.status.credentials_path);
                }
                if !self.status_loading
                    && !self.has_removable_credentials()
                    && (key::matches(msg, &[&self.keys.enter])
                        || key::matches(msg, &[&self.keys.close]))
                {
                    return self.close_after_result();
                }
                if key::matches(msg, &[&self.keys.close]) || key::matches(msg, &[&self.keys.no]) {
                    self.close_inner();
                    let close = self.close_self_cmd();
                    return match self.on_discard.take() {
                        Some(d) => tea::sequence(vec![close, d]),
                        None => close,
                    };
                }
                if key::matches(msg, &[&self.keys.yes])
                    && !self.status_loading
                    && self.has_removable_credentials()
                    && self.layout().compact.is_empty()
                {
                    return self.start_logout();
                }
            }
            LogoutStep::Removing => {
                if key::matches(msg, &[&self.keys.close]) {
                    if !self.cancelling {
                        self.cancelling = true;
                        if let Some(c) = &self.cancel {
                            c.cancel.cancel();
                        }
                        return Cmd::none();
                    }
                    let name = self.provider_name().to_string();
                    self.close_inner();
                    let close = self.close_self_cmd();
                    let notice = notification::info_cmd(format!(
                        "{name} sign-out cancellation requested; removal may still finish if already in progress."
                    ));
                    return match self.on_discard.take() {
                        Some(d) => tea::sequence(vec![close, notice, d]),
                        None => tea::sequence(vec![close, notice]),
                    };
                }
            }
            LogoutStep::Success => {
                if self.status_loading {
                    if key::matches(msg, &[&self.keys.close]) {
                        self.close_inner();
                        let close = self.close_self_cmd();
                        return match self.on_discard.take() {
                            Some(d) => tea::sequence(vec![close, d]),
                            None => close,
                        };
                    }
                    return Cmd::none();
                }
                if key::matches(msg, &[&self.keys.close]) || key::matches(msg, &[&self.keys.enter])
                {
                    return self.close_after_result();
                }
            }
            LogoutStep::Error => {
                if key::matches(msg, &[&self.keys.close]) {
                    self.close_inner();
                    let close = self.close_self_cmd();
                    return match self.on_discard.take() {
                        Some(d) => tea::sequence(vec![close, d]),
                        None => close,
                    };
                }
                if key::matches(msg, &[&self.keys.retry]) {
                    return self.start_logout();
                }
            }
        }
        Cmd::none()
    }

    fn close_after_cancellation(&mut self, removed: bool, err: Option<&AuthError>) -> Cmd {
        let name = self.provider_name().to_string();
        let notice = if matches!(err, Some(AuthError::Canceled)) {
            notification::info_cmd(format!(
                "{name} sign-out cancelled. Stored credentials were not removed."
            ))
        } else if err.is_none() && removed {
            notification::info_cmd(format!(
                "{name} sign-out completed before cancellation; local credentials were removed."
            ))
        } else if err.is_none() {
            notification::info_cmd(format!(
                "{name} sign-out cancelled; no stored credentials were found."
            ))
        } else {
            let err_str = err.map(|e| e.to_string()).unwrap_or_default();
            notification::error_cmd(format!(
                "{name} sign-out failed before cancellation completed: {}",
                sanitize_terminal_text(&err_str)
            ))
        };
        let close = self.close_self_cmd();
        match self.on_discard.take() {
            Some(d) => tea::sequence(vec![close, notice, d]),
            None => tea::sequence(vec![close, notice]),
        }
    }

    fn layout(&self) -> LogoutLayout {
        let dialog_width = self.base.compute_dialog_width(
            LOGOUT_DIALOG_WIDTH_PERCENT,
            LOGOUT_DIALOG_MIN_WIDTH,
            LOGOUT_DIALOG_MAX_WIDTH,
        );
        let content_width = self.base.content_width(dialog_width, 2).max(1);
        let inner_width = (content_width - self.scrollview.reserved_cols() as i32).max(1);

        let st = styles::current();
        let title = render_title(
            &self.dialog_title(),
            content_width,
            st.dialog_title_style.clone(),
        );
        let mut max_height = 32i32;
        let screen_h = self.base.height();
        if screen_h > 0 {
            if screen_h <= 18 {
                max_height = screen_h;
            } else {
                max_height = screen_h.min((screen_h * 85 / 100).max(12));
            }
        }

        let pad = st.dialog_style.get_padding();
        let v_frame = (st.dialog_style.get_vertical_border_size() + pad[0] + pad[2]) as i32;
        let fixed_height = v_frame + lipgloss::height(&title) as i32 + 1;
        let body_lines: Vec<String> = self
            .render_body(inner_width)
            .split('\n')
            .map(String::from)
            .collect();
        let mut footer_lines = self.render_footer_lines(content_width, false);

        let confirming = self.step == LogoutStep::Confirm
            && !self.status_loading
            && self.has_removable_credentials();
        let mut min_viewport = 1i32;
        if confirming {
            min_viewport = lipgloss::height(&self.render_status_summary(inner_width)) as i32 + 1;
        }
        let mut avail = max_height - fixed_height - footer_rows(&footer_lines);
        if body_lines.len() as i32 > avail {
            footer_lines = self.render_footer_lines(content_width, true);
            avail = max_height - fixed_height - footer_rows(&footer_lines);
        }
        if (self.base.width() > 0 && dialog_width > self.base.width())
            || (self.base.height() > 0 && avail < min_viewport)
        {
            return self.compact_layout(confirming);
        }
        let viewport = body_lines.len().min(avail.max(1) as usize).max(1);

        LogoutLayout {
            dialog_width,
            content_width,
            viewport,
            title,
            body_lines,
            footer_lines,
            compact: String::new(),
        }
    }

    fn compact_layout(&self, confirming: bool) -> LogoutLayout {
        let st = styles::current();
        let width = self.base.width().max(1);
        let height = self.base.height().max(1) as usize;
        let (body, mut help) = if confirming {
            let mut message = "Terminal too small. Resize to confirm.";
            if (width as usize) < message.len() {
                message = "Resize to confirm";
            }
            let b = st
                .warning_style
                .render(&ansi::truncate(message, width as usize, "…"));
            (b, "Esc cancel".to_string())
        } else {
            (
                self.render_body(width),
                self.render_footer_lines(width, false).join("\n"),
            )
        };
        if lipgloss::width(&help) > width as usize
            || lipgloss::height(&help) > height
            || !ansi::strip(&help).contains("Esc")
        {
            help = ansi::truncate("Esc", width as usize, "");
        }
        let mut lines: Vec<String> = body
            .split('\n')
            .take(height.saturating_sub(lipgloss::height(&help)))
            .map(|l| ansi::truncate(l, width as usize, "…"))
            .collect();
        lines.push(help);
        let view = lines.join("\n");
        LogoutLayout {
            dialog_width: lipgloss::width(&view) as i32,
            content_width: 0,
            viewport: 0,
            title: String::new(),
            body_lines: Vec::new(),
            footer_lines: Vec::new(),
            compact: view,
        }
    }

    fn render_footer_lines(&self, width: i32, scrollable: bool) -> Vec<String> {
        let st = styles::current();
        let mut lines = Vec::new();
        let mut pairs: Vec<&str> = Vec::new();
        match self.step {
            LogoutStep::Confirm => {
                if self.status_loading {
                    pairs.extend_from_slice(&["Esc", "cancel"]);
                } else if self.has_removable_credentials() {
                    let question = if self.status.corrupt {
                        format!(
                            "Remove corrupt local {} credentials file?",
                            self.provider_name()
                        )
                    } else {
                        format!("Remove local {} credentials?", self.provider_name())
                    };
                    for l in st
                        .dialog_question_style
                        .clone()
                        .width(width.max(0) as usize)
                        .render(&question)
                        .split('\n')
                    {
                        lines.push(l.to_string());
                    }
                    if scrollable {
                        pairs.extend_from_slice(&["↑/↓", "scroll"]);
                    }
                    pairs.extend_from_slice(&["y", "remove", "n/Esc", "cancel"]);
                } else {
                    if scrollable {
                        pairs.extend_from_slice(&["↑/↓", "scroll"]);
                    }
                    if self.can_copy_path() {
                        pairs.extend_from_slice(&["c", "copy path"]);
                    }
                    pairs.extend_from_slice(&["Enter/Esc", "close"]);
                }
            }
            LogoutStep::Removing => {
                if self.cancelling {
                    pairs.extend_from_slice(&["Esc", "force close"]);
                } else {
                    pairs.extend_from_slice(&["Esc", "cancel"]);
                }
            }
            LogoutStep::Success => {
                if self.status_loading {
                    pairs.extend_from_slice(&["Esc", "cancel"]);
                } else {
                    if scrollable {
                        pairs.extend_from_slice(&["↑/↓", "scroll"]);
                    }
                    pairs.extend_from_slice(&["Enter/Esc", "close"]);
                }
            }
            LogoutStep::Error => {
                if scrollable {
                    pairs.extend_from_slice(&["↑/↓", "scroll"]);
                }
                pairs.extend_from_slice(&["r", "retry", "Esc", "close"]);
            }
        }
        let owned: Vec<String> = pairs.into_iter().map(String::from).collect();
        lines.extend(render_wrapped_help_lines(width, &owned));
        lines
    }

    fn render_body(&self, width: i32) -> String {
        match self.step {
            LogoutStep::Confirm => self.render_confirm_body(width),
            LogoutStep::Removing => self.render_removing_body(width),
            LogoutStep::Success => self.render_success_body(width),
            LogoutStep::Error => self.render_error_body(width),
        }
    }

    fn render_status_summary(&self, width: i32) -> String {
        let st = styles::current();
        let w = width.max(0) as usize;
        if self.status.unreadable {
            st.warning_style
                .clone()
                .width(w)
                .render("Status: Credentials entry is unreadable, a directory, or a symlink")
        } else if self.status.signed_in && !self.status.account_label.is_empty() {
            st.success_style.clone().width(w).render(&format!(
                "Status: Signed in as {}",
                sanitize_terminal_text(&self.status.account_label)
            ))
        } else if self.status.signed_in {
            st.success_style
                .clone()
                .width(w)
                .render("Status: Signed in")
        } else if self.status.corrupt {
            st.warning_style
                .clone()
                .width(w)
                .render("Status: Stored credentials file is corrupt")
        } else if self.status.has_stored_file {
            st.warning_style
                .clone()
                .width(w)
                .render("Status: Incomplete local credentials file found")
        } else {
            st.muted_style
                .clone()
                .width(w)
                .render("Status: Not signed in (no local credentials file found)")
        }
    }

    fn render_confirm_body(&self, width: i32) -> String {
        let st = styles::current();
        let w = width.max(0) as usize;
        if self.status_loading {
            let frames = ["⠋", "⠙", "⠹", "⠸"];
            return st.info_style.clone().width(w).render(&format!(
                "{} Checking local {} credentials…",
                frames[self.frame % frames.len()],
                self.provider_name()
            ));
        }

        if self.status.unreadable {
            let mut path = self.status.credentials_path.clone();
            let mut label = "Inspect and remove it manually:";
            if path.is_empty() {
                path = "~/.config/cagent/chatgpt-auth.json".to_string();
            } else if !self.can_copy_path() {
                label = "Escaped path (display only)";
                path = format!("{path:?}").replace(' ', r"\x20");
            }
            let mut blocks = vec![self.render_status_summary(width)];
            if !self.stale_notice.is_empty() {
                blocks.push(String::new());
                blocks.push(st.warning_style.clone().width(w).render(&self.stale_notice));
            }
            blocks.push(String::new());
            blocks.push(st.warning_style.clone().width(w).render(
                "For safety, /logout will not remove an entry whose contents cannot be read and verified.",
            ));
            blocks.push(String::new());
            blocks.push(st.dialog_content_style.clone().width(w).render(label));
            blocks.push(st.dialog_content_style.render(&hardwrap(&path, w)));
            return blocks.join("\n");
        }

        if !self.has_removable_credentials() {
            let mut blocks = vec![self.render_status_summary(width)];
            if !self.stale_notice.is_empty() {
                blocks.push(String::new());
                blocks.push(st.warning_style.clone().width(w).render(&self.stale_notice));
            }
            blocks.push(String::new());
            blocks.push(
                st.dialog_content_style
                    .clone()
                    .width(w)
                    .render("There are no stored local credentials to remove."),
            );
            if self.status.env_override_active {
                blocks.push(String::new());
                blocks.push(st.warning_style.clone().width(w).render(
                    "An explicit token (CHATGPT_OAUTH_TOKEN or token_key) remains configured.",
                ));
            } else {
                blocks.push(String::new());
                blocks.push(st.muted_style.clone().width(w).render(
                    "Any CHATGPT_OAUTH_TOKEN or custom model token_key set via environment, env file, or secrets is not managed by /logout.",
                ));
            }
            return blocks.join("\n");
        }

        let name = self.provider_name();
        let mut blocks = vec![self.render_status_summary(width)];
        if !self.stale_notice.is_empty() {
            blocks.push(st.warning_style.clone().width(w).render(&self.stale_notice));
        }

        let mut warnings = vec![
            "• Stop older Docker Agent processes. They can recreate credentials in this config."
                .to_string(),
            "• Shared config: signs out all tabs and Docker Agent sessions.".to_string(),
            "• Local only: browser sign-in and server tokens stay active.".to_string(),
        ];
        if self.status.env_override_active {
            warnings.push(
                "• Explicit token (CHATGPT_OAUTH_TOKEN or token_key) remains configured."
                    .to_string(),
            );
        } else {
            warnings.push(
                "• Env / token_key: explicit CHATGPT_OAUTH_TOKEN or custom model token_key values remain active."
                    .to_string(),
            );
        }
        if self.status.active_model_uses_provider {
            warnings.push(format!(
                "• Current {name} model: requests relying on stored credentials may fail."
            ));
        } else {
            warnings.push(format!(
                "• Active {name} models: requests relying on stored credentials may fail."
            ));
        }

        for warn in warnings {
            blocks.push(st.warning_style.clone().width(w).render(&warn));
        }
        blocks.join("\n")
    }

    fn render_removing_body(&self, width: i32) -> String {
        let frames = ["⠋", "⠙", "⠹", "⠸"];
        let g = frames[self.frame % frames.len()];
        let msg = if self.cancelling {
            format!("{g} Cancelling sign-out…")
        } else {
            format!("{g} Removing local {} credentials…", self.provider_name())
        };
        styles::current()
            .info_style
            .clone()
            .width(width.max(0) as usize)
            .render(&msg)
    }

    fn render_success_body(&self, width: i32) -> String {
        let st = styles::current();
        let w = width.max(0) as usize;
        if self.status_loading {
            return st
                .muted_style
                .clone()
                .width(w)
                .render("Checking active configuration…");
        }
        let name = self.provider_name();
        let mut blocks = Vec::new();
        if self.status.signed_in {
            blocks.push(st.warning_style.clone().width(w).render(
                "New local credentials are active (for example, from a concurrent sign-in).",
            ));
        } else if self.removed {
            blocks.push(
                st.success_style
                    .clone()
                    .width(w)
                    .render(&format!("✓ Signed out of {name} locally.")),
            );
            blocks.push(String::new());
            blocks.push(st.dialog_content_style.clone().width(w).render(
                "Local credentials were removed. Other tabs and sessions sharing this config will no longer use the stored login.",
            ));
            blocks.push(String::new());
            blocks.push(st.muted_style.clone().width(w).render(
                "This is a local-only sign-out; your browser session and server-side tokens were not revoked.",
            ));
        } else {
            blocks.push(
                st.info_style
                    .clone()
                    .width(w)
                    .render(&format!("No stored {name} credentials were found.")),
            );
            blocks.push(String::new());
            blocks.push(st.dialog_content_style.clone().width(w).render(
                "The local credentials file was already absent (for example, removed by another session).",
            ));
        }

        if self.status.env_override_active {
            blocks.push(String::new());
            blocks.push(st.warning_style.clone().width(w).render(
                "An explicit token (CHATGPT_OAUTH_TOKEN or token_key) remains configured.",
            ));
        }
        if self.status.active_model_uses_provider && !self.status.signed_in {
            blocks.push(String::new());
            blocks.push(st.warning_style.clone().width(w).render(&format!(
                "Your current agent uses a {name} model; requests relying on stored credentials may fail until /login or /model."
            )));
        } else if !self.status.env_override_active && !self.status.signed_in {
            blocks.push(String::new());
            blocks.push(
                st.muted_style
                    .clone()
                    .width(w)
                    .render("Sign in again anytime with /login, or switch models with /model."),
            );
        }
        blocks.join("\n")
    }

    fn render_error_body(&self, width: i32) -> String {
        let st = styles::current();
        let w = width.max(0) as usize;
        let err_text = match &self.err {
            Some(e) => sanitize_terminal_text(&e.to_string()),
            None => "unknown error".to_string(),
        };
        let mut blocks = vec![st
            .error_style
            .clone()
            .width(w)
            .render(&format!("✗ Sign-out failed: {err_text}"))];

        match &self.err {
            Some(AuthError::ReadOnlyFs(_)) => {
                blocks.push(String::new());
                blocks.push(st.warning_style.clone().width(w).render(
                    "The config directory is mounted read-only (for example, inside a sandbox with a read-only config mount). Remove the credentials file from a host where the config directory is writable.",
                ));
            }
            Some(AuthError::PermissionDenied(_)) => {
                blocks.push(String::new());
                blocks.push(st.warning_style.clone().width(w).render(
                    "Permission denied removing the stored credentials file. Check config directory permissions or remove the file manually.",
                ));
            }
            _ => {}
        }

        blocks.push(String::new());
        blocks.push(
            st.dialog_content_style
                .clone()
                .width(w)
                .render("Stored credentials may still be present on disk."),
        );
        blocks.join("\n")
    }

    fn can_copy_path(&self) -> bool {
        let path = &self.status.credentials_path;
        if self.status_loading || !self.status.unreadable || path.is_empty() {
            return false;
        }
        path.chars().all(|c| !c.is_control())
    }
}

struct LogoutLayout {
    dialog_width: i32,
    content_width: i32,
    viewport: usize,
    title: String,
    body_lines: Vec<String>,
    footer_lines: Vec<String>,
    compact: String,
}

impl LogoutLayout {
    fn dialog_height(&self) -> i32 {
        if !self.compact.is_empty() {
            return lipgloss::height(&self.compact) as i32;
        }
        let st = styles::current();
        let pad = st.dialog_style.get_padding();
        let v_frame = (st.dialog_style.get_vertical_border_size() + pad[0] + pad[2]) as i32;
        self.viewport as i32
            + v_frame
            + lipgloss::height(&self.title) as i32
            + 1
            + footer_rows(&self.footer_lines)
    }
}

fn render_wrapped_help_lines(width: i32, pairs: &[String]) -> Vec<String> {
    if pairs.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 2usize;
    while i <= pairs.len() {
        if i > start + 2 && help_keys_width(&pairs[start..i]) > width {
            for l in render_help_keys(width, &pairs[start..i - 2]).split('\n') {
                lines.push(l.to_string());
            }
            start = i - 2;
        }
        i += 2;
    }
    for l in render_help_keys(width, &pairs[start..]).split('\n') {
        lines.push(l.to_string());
    }
    lines
}

/// Plain-text `ansi.Hardwrap(s, width, true)`: breaks by display cells, not
/// chars, so wide (CJK) runes never overflow and get truncated by the frame.
fn hardwrap(s: &str, width: usize) -> String {
    if width == 0 || ansi::string_width(s) <= width {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + s.len() / width);
    let mut line_width = 0;
    let mut rest = s;
    while !rest.is_empty() {
        let (cluster, w) = ansi::first_grapheme_cluster(rest);
        if cluster.is_empty() {
            break;
        }
        if line_width > 0 && line_width + w > width {
            out.push('\n');
            line_width = 0;
        }
        out.push_str(cluster);
        line_width += w;
        rest = &rest[cluster.len()..];
    }
    out
}

impl Sizeable for LogoutDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for LogoutDialog {
    fn init(&mut self) -> Cmd {
        self.start_status_load()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        if self.closed {
            return Cmd::none();
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(k);
            if !quit.is_none() {
                self.close_inner();
                return quit;
            }
        }
        let (handled, cmd) = self.scrollview.update(&msg);
        if handled {
            return cmd;
        }

        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        if let Some(loaded) = msg.downcast_ref::<LogoutStatusLoadedMsg>() {
            if loaded.owner != self.owner_id() || loaded.seq != self.status_seq {
                return Cmd::none();
            }
            self.status = loaded.status.clone();
            self.status_loading = false;
            self.scrollview.set_scroll_offset(0);
            if self.verify_on_close || self.step == LogoutStep::Success {
                let closing = self.verify_on_close;
                self.verify_on_close = false;
                let report_replacement = self.on_success.is_none() && self.status.signed_in;
                if self.status.unreadable
                    || (!report_replacement && self.has_removable_credentials())
                {
                    self.step = LogoutStep::Confirm;
                    self.stale_notice =
                        "Stored credentials changed. Review the updated status before continuing."
                            .to_string();
                } else if closing {
                    self.close_inner();
                    let close = self.close_self_cmd();
                    return match self.on_success.take() {
                        Some(s) => tea::sequence(vec![close, s]),
                        None => close,
                    };
                }
            }
            return Cmd::none();
        }
        if let Some(completed) = msg.downcast_ref::<LogoutCompletedMsg>() {
            if completed.owner != self.owner_id() || completed.seq != self.logout_seq {
                return Cmd::none();
            }
            self.cancel = None;
            if self.cancelling {
                self.closed = true;
                self.cancelling = false;
                return self.close_after_cancellation(completed.removed, completed.err.as_ref());
            }
            if let Some(ref err) = completed.err {
                if matches!(err, AuthError::Canceled) {
                    self.closed = true;
                    return self.close_after_cancellation(false, Some(err));
                }
                if matches!(err, AuthError::CredentialsChanged) {
                    self.stale_notice = "Stored credentials changed before sign-out (for example, another session signed in). Review the updated status below.".to_string();
                    self.step = LogoutStep::Confirm;
                    return self.start_status_load();
                }
                self.step = LogoutStep::Error;
                self.err = Some(err.clone());
                self.scrollview.set_scroll_offset(0);
                return Cmd::none();
            }
            self.removed = completed.removed;
            self.step = LogoutStep::Success;
            self.scrollview.set_scroll_offset(0);
            return self.start_status_load();
        }
        if let Some(tick) = msg.downcast_ref::<LogoutTickMsg>() {
            if tick.owner != self.owner_id() {
                return Cmd::none();
            }
            if self.step == LogoutStep::Removing || self.status_loading {
                let elapsed = (self.now)()
                    .duration_since(self.started_at)
                    .unwrap_or(Duration::ZERO);
                self.frame = animation::timed_step(elapsed, LOGIN_SPINNER_FRAME_DURATION);
                return self.tick();
            }
            return Cmd::none();
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            return self.handle_key(k);
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let l = self.layout();
        if !l.compact.is_empty() {
            return l.compact;
        }
        let dialog_width = l.dialog_width;
        let dialog_height = l.dialog_height();
        let title_height = lipgloss::height(&l.title) as i32;
        self.scrollview
            .set_size(l.content_width.max(0) as usize, l.viewport);
        let len = l.body_lines.len();
        self.scrollview.set_content(l.body_lines, len);

        let (row, col) = center_position(
            self.base.width(),
            self.base.height(),
            dialog_width,
            dialog_height,
        );
        let st = styles::current();
        let pad = st.dialog_style.get_padding();
        let frame_top = st.dialog_style.get_border_top_size() as i32 + pad[0] as i32;
        let frame_left = st.dialog_style.get_border_left_size() as i32 + pad[3] as i32;
        self.scrollview
            .set_position(col + frame_left, row + frame_top + title_height + 1);

        let mut parts = vec![l.title, render_separator(l.content_width)];
        parts.extend(self.scrollview.view().split('\n').map(String::from));
        if !l.footer_lines.is_empty() {
            parts.push(String::new());
            parts.extend(l.footer_lines);
        }
        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        let joined = lipgloss::join_vertical(Position::Left, &refs);
        st.dialog_style
            .clone()
            .width(l.dialog_width.max(0) as usize)
            .render(&joined)
    }
}

impl Dialog for LogoutDialog {
    fn position(&mut self) -> (i32, i32) {
        let l = self.layout();
        center_position(
            self.base.width(),
            self.base.height(),
            l.dialog_width,
            l.dialog_height(),
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.scrollview)
    }

    fn fixed_position(&self) -> bool {
        true
    }

    fn is_logout_dialog(&self) -> bool {
        true
    }

    fn close(&mut self) {
        self.close_inner();
    }
}
