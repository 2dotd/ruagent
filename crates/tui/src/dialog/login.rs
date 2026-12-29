//! Port of `docker-agent/pkg/tui/dialog/login.go`.

use std::any::Any;
use std::fmt;
use std::sync::{Arc, Mutex};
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
    center_position, handle_quit, help_keys_width, new_content, render_help_keys, render_separator,
    render_title, BaseDialog,
};
use crate::dialog::common::dialog::{Broadcastable, Dialog};
use crate::dialog::dialog::CloseLoginDialogMsg;
use crate::lipgloss::{self, Position};
use crate::styles;
use crate::tea::{self, Cmd, KeyPressMsg, Msg, WindowSizeMsg};

const LOGIN_DIALOG_WIDTH_PERCENT: i32 = 75;
const LOGIN_DIALOG_MIN_WIDTH: i32 = 52;
const LOGIN_DIALOG_MAX_WIDTH: i32 = 92;
pub(crate) const LOGIN_SPINNER_FRAME_DURATION: Duration = animation::CHAT_SPINNER_FRAME_DURATION;
const LOGIN_AUTH_URL_HYPERLINK_ID: &str = "id=login-auth-url";

/// Typed error for `/login` and `/logout` flows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    Canceled,
    CredentialsChanged,
    ReadOnlyFs(String),
    PermissionDenied(String),
    Other(String),
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuthError::Canceled => f.write_str("context canceled"),
            AuthError::CredentialsChanged => {
                f.write_str("stored credentials changed before sign-out")
            }
            AuthError::ReadOnlyFs(s) | AuthError::PermissionDenied(s) | AuthError::Other(s) => {
                f.write_str(s)
            }
        }
    }
}

impl std::error::Error for AuthError {}

/// Describes a provider's current local credential state (`LoginStatus`).
#[derive(Debug, Clone, Default)]
pub struct LoginStatus {
    pub signed_in: bool,
    pub has_stored_file: bool,
    pub account_label: String,
    pub corrupt: bool,
    pub unreadable: bool,
    pub credentials_path: String,
    pub env_override_active: bool,
    pub active_model_uses_provider: bool,
    pub fingerprint: Option<Arc<dyn Any + Send + Sync>>,
}

/// Summarizes a completed sign-in for display (`LoginOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoginOutcome {
    pub account_label: String,
}

/// Interactive login flow started by a `LoginProvider` (`LoginFlow`).
pub trait LoginFlow: Send + Sync {
    fn auth_url(&self) -> String;
    fn open_browser(&self, ctx: &Context) -> Result<(), AuthError>;
    fn wait(&self, ctx: &Context) -> Result<LoginOutcome, AuthError>;
    fn cancel(&self) -> Result<LoginOutcome, AuthError>;
    fn close(&self) -> Result<(), AuthError>;
}

pub type StatusFn = Arc<dyn Fn() -> LoginStatus + Send + Sync>;
pub type StartFn = Arc<dyn Fn(&Context) -> Result<Arc<dyn LoginFlow>, AuthError> + Send + Sync>;
pub type LogoutFn = Arc<
    dyn Fn(&Context, Option<Arc<dyn Any + Send + Sync>>) -> Result<bool, AuthError> + Send + Sync,
>;

/// Authentication provider supported by `/login` and `/logout` (`LoginProvider`).
#[derive(Clone, Default)]
pub struct LoginProvider {
    pub id: String,
    pub name: String,
    pub callback_note: String,
    pub effect_note: String,
    pub status: Option<StatusFn>,
    pub start: Option<StartFn>,
    pub logout: Option<LogoutFn>,
}

/// Customizes a login dialog (`LoginDialogOption`).
pub type LoginDialogOption = Box<dyn FnOnce(&mut LoginDialog)>;
type ClipboardWriteFn = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Overrides the clipboard writer used when copying the authorization URL.
pub fn with_login_clipboard_writer(
    f: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static,
) -> LoginDialogOption {
    Box::new(move |d| {
        d.clipboard_write = Arc::new(f);
    })
}

/// Runs `cmd` after the user dismisses a successful login.
pub fn with_login_success_command(cmd: Cmd) -> LoginDialogOption {
    Box::new(move |d| {
        d.on_success = Some(cmd);
    })
}

/// Configures `cmd` to run if an auth dialog is cancelled/discarded (`SetAuthDiscardCommand`).
pub fn set_auth_discard_command(d: &mut dyn Dialog, cmd: Cmd) {
    let any = d.as_any_mut();
    if let Some(login) = any.downcast_mut::<LoginDialog>() {
        login.on_discard = Some(cmd);
    } else if let Some(logout) = any.downcast_mut::<crate::dialog::logout::LogoutDialog>() {
        logout.on_discard = Some(cmd);
    }
}

/// Releases a rejected auth dialog and returns its discard command (`DiscardAuthDialog`).
pub fn discard_auth_dialog(d: &mut dyn Dialog) -> Cmd {
    let any = d.as_any_mut();
    if let Some(login) = any.downcast_mut::<LoginDialog>() {
        login.close_inner();
        return login.on_discard.take().unwrap_or_else(Cmd::none);
    }
    if let Some(logout) = any.downcast_mut::<crate::dialog::logout::LogoutDialog>() {
        logout.close_inner();
        return logout.on_discard.take().unwrap_or_else(Cmd::none);
    }
    Cmd::none()
}

/// Reports whether `d` is the `/login` dialog (`IsLoginDialog`).
pub fn is_login_dialog(d: &mut dyn Dialog) -> bool {
    d.is_login_dialog()
}

/// Reports whether `d` is either `/login` or `/logout` (`IsAuthDialog`).
pub fn is_auth_dialog(d: &mut dyn Dialog) -> bool {
    d.is_login_dialog() || d.is_logout_dialog()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoginStep {
    Starting,
    Authorizing,
    Success,
    Error,
}

#[derive(Default)]
struct LoginStartSlotState {
    cancelled: bool,
    flow: Option<Arc<dyn LoginFlow>>,
}

#[derive(Clone, Default)]
struct LoginStartSlot(Arc<Mutex<LoginStartSlotState>>);

impl LoginStartSlot {
    fn bind(&self, ctx: &Context, flow: Arc<dyn LoginFlow>) -> bool {
        let mut g = self.0.lock().unwrap();
        if g.cancelled || ctx.is_cancelled() {
            g.cancelled = true;
            drop(g);
            let _ = flow.cancel();
            return false;
        }
        g.flow = Some(flow);
        true
    }

    fn cancel(&self) -> Result<LoginOutcome, AuthError> {
        let flow = {
            let mut g = self.0.lock().unwrap();
            g.cancelled = true;
            g.flow.take()
        };
        match flow {
            Some(f) => f.cancel(),
            None => Err(AuthError::Canceled),
        }
    }
}

#[derive(Clone)]
pub(crate) struct LoginStartedMsg {
    owner: usize,
    flow: Option<Arc<dyn LoginFlow>>,
    err: Option<AuthError>,
}

impl Broadcastable for LoginStartedMsg {
    fn broadcast_to_dialogs(&self) {}
}

#[derive(Clone)]
pub(crate) struct LoginCompletedMsg {
    owner: usize,
    outcome: LoginOutcome,
    err: Option<AuthError>,
}

impl Broadcastable for LoginCompletedMsg {
    fn broadcast_to_dialogs(&self) {}
}

#[derive(Clone)]
pub(crate) struct LoginBrowserOpenedMsg {
    owner: usize,
    pub(crate) err: Option<AuthError>,
}

impl Broadcastable for LoginBrowserOpenedMsg {
    fn broadcast_to_dialogs(&self) {}
}

#[derive(Clone)]
pub(crate) struct LoginClipboardCopiedMsg {
    owner: usize,
    err: Option<String>,
}

impl Broadcastable for LoginClipboardCopiedMsg {
    fn broadcast_to_dialogs(&self) {}
}

#[derive(Clone)]
pub(crate) struct LoginURLSavedMsg {
    owner: usize,
    path: String,
    err: Option<String>,
}

impl Broadcastable for LoginURLSavedMsg {
    fn broadcast_to_dialogs(&self) {}
}

#[derive(Clone)]
pub(crate) struct LoginTickMsg {
    pub(crate) owner: usize,
}

impl Broadcastable for LoginTickMsg {
    fn broadcast_to_dialogs(&self) {}
}

struct LoginDialogKeys {
    close: Binding,
    enter: Binding,
    open: Binding,
    copy: Binding,
    save: Binding,
    plain: Binding,
    up: Binding,
    down: Binding,
    pgup: Binding,
    pgdown: Binding,
    home: Binding,
    end: Binding,
}

fn login_dialog_keys() -> LoginDialogKeys {
    LoginDialogKeys {
        close: Binding::new().with_keys(&["esc"]),
        enter: Binding::new().with_keys(&["enter"]),
        open: Binding::new().with_keys(&["o"]),
        copy: Binding::new().with_keys(&["c"]),
        save: Binding::new().with_keys(&["s"]),
        plain: Binding::new().with_keys(&["p"]),
        up: Binding::new().with_keys(&["up", "k"]),
        down: Binding::new().with_keys(&["down", "j"]),
        pgup: Binding::new().with_keys(&["pgup"]),
        pgdown: Binding::new().with_keys(&["pgdown"]),
        home: Binding::new().with_keys(&["home"]),
        end: Binding::new().with_keys(&["end"]),
    }
}

/// Interactive `/login` modal (`loginDialog`).
pub struct LoginDialog {
    base: BaseDialog,
    ctx: Context,
    provider: LoginProvider,
    pub(crate) step: LoginStep,
    status: LoginStatus,
    was_signed_in: bool,
    active_slot: Option<LoginStartSlot>,
    flow: Option<Arc<dyn LoginFlow>>,
    flow_ctx: Option<Context>,
    auth_url: String,
    cancel: Option<Context>,
    closed: bool,
    pub(crate) plain_copy: bool,
    plain_offset: usize,
    pub(crate) now: Box<dyn Fn() -> SystemTime + Send>,
    started_at: SystemTime,
    pub(crate) frame: usize,
    browser_notice: String,
    browser_failed: bool,
    copied_notice: String,
    copy_pending: bool,
    save_notice: String,
    copy_failed: bool,
    outcome: LoginOutcome,
    err: Option<AuthError>,
    clipboard_write: ClipboardWriteFn,
    on_success: Option<Cmd>,
    pub(crate) on_discard: Option<Cmd>,
    pub(crate) scrollview: scrollview::Model,
    keys: LoginDialogKeys,
}

/// Creates the `/login` modal for `provider` (`NewLoginDialog`).
pub fn new_login_dialog(
    ctx: Context,
    provider: LoginProvider,
    opts: Vec<LoginDialogOption>,
) -> Box<dyn Dialog> {
    let mut d = LoginDialog {
        base: BaseDialog::new(),
        ctx,
        provider,
        step: LoginStep::Starting,
        status: LoginStatus::default(),
        was_signed_in: false,
        active_slot: None,
        flow: None,
        flow_ctx: None,
        auth_url: String::new(),
        cancel: None,
        closed: false,
        plain_copy: false,
        plain_offset: 0,
        now: Box::new(SystemTime::now),
        started_at: SystemTime::now(),
        frame: 0,
        browser_notice: String::new(),
        browser_failed: false,
        copied_notice: String::new(),
        copy_pending: false,
        save_notice: String::new(),
        copy_failed: false,
        outcome: LoginOutcome::default(),
        err: None,
        clipboard_write: Arc::new(|s| clipboard::write(s).map_err(|e| e.to_string())),
        on_success: None,
        on_discard: None,
        scrollview: scrollview::Model::new()
            .with_reserve_scrollbar_space(true)
            .with_key_map(Some(scrollview::read_only_scroll_key_map())),
        keys: login_dialog_keys(),
    };
    for opt in opts {
        opt(&mut d);
    }
    d.refresh_status();
    Box::new(d)
}

impl LoginDialog {
    fn owner_id(&self) -> usize {
        self as *const Self as usize
    }

    fn set_plain_copy(&mut self, on: bool) {
        if self.plain_copy == on {
            return;
        }
        self.plain_copy = on;
        self.plain_offset = 0;
        if on {
            self.scrollview.clear_scrollbar_pointer();
        }
    }

    fn close_self_cmd(&self) -> Cmd {
        cmd_handler(CloseLoginDialogMsg {
            owner: self.owner_id(),
        })
    }

    pub(crate) fn close_inner(&mut self) {
        self.closed = true;
        let _ = self.cancel_active();
    }

    fn cancel_active(&mut self) -> Option<std::sync::mpsc::Receiver<LoginCompletedMsg>> {
        if let Some(c) = self.cancel.take() {
            c.cancel.cancel();
        }
        self.flow_ctx = None;
        let cancel_fn: Option<Box<dyn FnOnce() -> Result<LoginOutcome, AuthError> + Send>> =
            if let Some(slot) = self.active_slot.take() {
                Some(Box::new(move || slot.cancel()))
            } else {
                self.flow.as_ref().map(|f| {
                    let f = Arc::clone(f);
                    Box::new(move || f.cancel())
                        as Box<dyn FnOnce() -> Result<LoginOutcome, AuthError> + Send>
                })
            };
        self.flow = None;
        self.auth_url.clear();
        self.plain_copy = false;
        self.plain_offset = 0;
        self.browser_notice.clear();
        self.browser_failed = false;
        self.copied_notice.clear();
        self.copy_failed = false;
        self.scrollview.clear_scrollbar_pointer();

        let cancel_fn = cancel_fn?;
        let owner = self.owner_id();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (outcome, err) = match cancel_fn() {
                Ok(o) => (o, None),
                Err(e) => (LoginOutcome::default(), Some(e)),
            };
            let _ = tx.send(LoginCompletedMsg {
                owner,
                outcome,
                err,
            });
        });
        Some(rx)
    }

    fn refresh_status(&mut self) {
        self.status = match &self.provider.status {
            Some(f) => f(),
            None => LoginStatus::default(),
        };
    }

    fn start(&mut self) -> Cmd {
        if self.closed {
            return Cmd::none();
        }
        let _ = self.cancel_active();
        self.refresh_status();
        self.was_signed_in = self.status.signed_in;
        self.err = None;
        self.outcome = LoginOutcome::default();
        self.scrollview.set_scroll_offset(0);

        let Some(start_fn) = self.provider.start.clone() else {
            self.step = LoginStep::Error;
            self.err = Some(AuthError::Other(format!(
                "login is not configured for provider {:?}",
                self.provider.name
            )));
            return Cmd::none();
        };

        self.step = LoginStep::Starting;
        self.started_at = (self.now)();
        self.frame = 0;
        let flow_ctx = self.ctx.child();
        self.flow_ctx = Some(flow_ctx.clone());
        self.cancel = Some(flow_ctx.clone());
        let slot = LoginStartSlot::default();
        self.active_slot = Some(slot.clone());

        let owner = self.owner_id();
        let slot_for_task = slot.clone();
        let flow_ctx_for_task = flow_ctx.clone();
        let start_cmd = Cmd::new(async move {
            let res = tokio::task::spawn_blocking(move || start_fn(&flow_ctx_for_task)).await;
            let (flow, err) = match res {
                Ok(Ok(f)) => {
                    if !slot_for_task.bind(&flow_ctx, Arc::clone(&f)) {
                        (None, Some(AuthError::Canceled))
                    } else {
                        (Some(f), None)
                    }
                }
                Ok(Err(e)) => (None, Some(e)),
                Err(_) => (None, Some(AuthError::Canceled)),
            };
            Some(crate::tea::msg(LoginStartedMsg { owner, flow, err }))
        });
        tea::batch(vec![start_cmd, self.tick()])
    }

    fn wait_for_flow(&self, flow: Arc<dyn LoginFlow>, wait_ctx: Context) -> Cmd {
        let owner = self.owner_id();
        Cmd::new(async move {
            let res = tokio::task::spawn_blocking(move || flow.wait(&wait_ctx)).await;
            let (outcome, err) = match res {
                Ok(Ok(o)) => (o, None),
                Ok(Err(e)) => (LoginOutcome::default(), Some(e)),
                Err(_) => (LoginOutcome::default(), Some(AuthError::Canceled)),
            };
            Some(crate::tea::msg(LoginCompletedMsg {
                owner,
                outcome,
                err,
            }))
        })
    }

    fn tick(&self) -> Cmd {
        let owner = self.owner_id();
        tea::tick(LOGIN_SPINNER_FRAME_DURATION, move |_| {
            crate::tea::msg(LoginTickMsg { owner })
        })
    }

    fn open_in_browser(&mut self) -> Cmd {
        if self.step != LoginStep::Authorizing {
            return Cmd::none();
        }
        let Some(flow) = self.flow.clone() else {
            return Cmd::none();
        };
        let Some(ctx) = self.flow_ctx.clone() else {
            return Cmd::none();
        };
        let owner = self.owner_id();
        self.browser_notice = "Launching browser…".to_string();
        self.browser_failed = false;
        Cmd::new(async move {
            let err = tokio::task::spawn_blocking(move || {
                if ctx.is_cancelled() {
                    Err(AuthError::Canceled)
                } else {
                    flow.open_browser(&ctx)
                }
            })
            .await
            .ok()
            .and_then(|r| r.err());
            Some(crate::tea::msg(LoginBrowserOpenedMsg { owner, err }))
        })
    }

    fn copy_auth_url(&mut self) -> Cmd {
        if self.step != LoginStep::Authorizing || self.auth_url.is_empty() || self.copy_pending {
            return Cmd::none();
        }
        let auth_url = self.auth_url.clone();
        let Some(ctx) = self.flow_ctx.clone() else {
            return Cmd::none();
        };
        let writer = Arc::clone(&self.clipboard_write);
        let owner = self.owner_id();
        self.copy_failed = false;
        self.copy_pending = true;
        self.copied_notice = "Requesting clipboard copy…".to_string();

        let url1 = auth_url.clone();
        let ctx1 = ctx.clone();
        let osc_cmd = Cmd::new(async move {
            if ctx1.is_cancelled() {
                return None;
            }
            tea::set_clipboard(url1).run().await
        });
        let writer_cmd = Cmd::new(async move {
            let err = tokio::task::spawn_blocking(move || {
                if ctx.is_cancelled() {
                    Err("context canceled".to_string())
                } else {
                    writer(&auth_url)
                }
            })
            .await
            .ok()
            .and_then(|r| r.err());
            Some(crate::tea::msg(LoginClipboardCopiedMsg { owner, err }))
        });
        tea::sequence(vec![osc_cmd, writer_cmd])
    }

    fn save_auth_url(&self) -> Cmd {
        let Some(ctx) = self.flow_ctx.clone() else {
            return Cmd::none();
        };
        if self.auth_url.is_empty() {
            return Cmd::none();
        }
        let auth_url = self.auth_url.clone();
        let owner = self.owner_id();
        Cmd::new(async move {
            let res = tokio::task::spawn_blocking(move || write_login_url(&ctx, &auth_url)).await;
            let (path, err) = match res {
                Ok(Ok(p)) => (p, None),
                Ok(Err(e)) => (String::new(), Some(e)),
                Err(e) => (String::new(), Some(e.to_string())),
            };
            Some(crate::tea::msg(LoginURLSavedMsg { owner, path, err }))
        })
    }

    fn handle_key(&mut self, msg: &KeyPressMsg) -> Cmd {
        match self.step {
            LoginStep::Starting | LoginStep::Authorizing => {
                if key::matches(msg, &[&self.keys.close]) {
                    self.closed = true;
                    let rx = self.cancel_active();
                    let Some(rx) = rx else {
                        return self.close_with_cancel_notice();
                    };
                    let close_cmd = self.close_self_cmd();
                    let provider_name = self.provider_display_name().to_string();
                    let was_signed_in = self.was_signed_in;
                    let on_success = self.on_success.take();
                    let on_discard = self.on_discard.take();
                    let notice_cmd = Cmd::new(async move {
                        let res = tokio::task::spawn_blocking(move || rx.recv()).await;
                        match res {
                            Ok(Ok(msg)) => {
                                let c = build_cancel_notice(
                                    &provider_name,
                                    was_signed_in,
                                    &msg.outcome,
                                    msg.err.as_ref(),
                                    on_success,
                                    on_discard,
                                );
                                c.run().await
                            }
                            _ => None,
                        }
                    });
                    return tea::sequence(vec![close_cmd, notice_cmd]);
                }
                if self.step == LoginStep::Authorizing {
                    if key::matches(msg, &[&self.keys.open]) {
                        return self.open_in_browser();
                    }
                    if key::matches(msg, &[&self.keys.copy]) {
                        return self.copy_auth_url();
                    }
                    if key::matches(msg, &[&self.keys.save]) {
                        return self.save_auth_url();
                    }
                    if key::matches(msg, &[&self.keys.plain]) {
                        self.set_plain_copy(!self.plain_copy);
                    } else if self.fixed_position() {
                        self.handle_plain_copy_scroll_key(msg);
                    }
                }
            }
            LoginStep::Success | LoginStep::Error => {
                if key::matches(msg, &[&self.keys.close]) || key::matches(msg, &[&self.keys.enter])
                {
                    let step = self.step;
                    self.close_inner();
                    let close = self.close_self_cmd();
                    let follow = if step == LoginStep::Success {
                        self.on_success.take()
                    } else {
                        self.on_discard.take()
                    };
                    return match follow {
                        Some(f) => tea::sequence(vec![close, f]),
                        None => close,
                    };
                }
            }
        }
        Cmd::none()
    }

    fn provider_display_name(&self) -> &str {
        if self.provider.name.is_empty() {
            "Provider"
        } else {
            &self.provider.name
        }
    }

    fn dialog_title(&self) -> String {
        if self.provider.name.is_empty() {
            "Sign In".to_string()
        } else {
            format!("Sign In — {}", self.provider.name)
        }
    }

    fn close_with_cancel_notice(&mut self) -> Cmd {
        let close = self.close_self_cmd();
        let display_name = self.provider_display_name().to_string();
        let notice = build_cancel_notice(
            &display_name,
            self.was_signed_in,
            &LoginOutcome::default(),
            Some(&AuthError::Canceled),
            None,
            self.on_discard.take(),
        );
        tea::sequence(vec![close, notice])
    }

    fn layout(&self) -> LoginLayout {
        let dialog_width = self.base.compute_dialog_width(
            LOGIN_DIALOG_WIDTH_PERCENT,
            LOGIN_DIALOG_MIN_WIDTH,
            LOGIN_DIALOG_MAX_WIDTH,
        );
        let content_width = self.base.content_width(dialog_width, 2).max(1);
        let inner_width = (content_width - self.scrollview.reserved_cols() as i32).max(1);

        let body_lines: Vec<String> = self
            .render_body(inner_width)
            .split('\n')
            .map(String::from)
            .collect();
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
        let mut help_lines = self.render_help_lines(content_width, false);
        let mut viewport = body_lines
            .len()
            .min((max_height - fixed_height - footer_rows(&help_lines)).max(1) as usize)
            .max(1);
        if body_lines.len() > viewport {
            help_lines = self.render_help_lines(content_width, true);
        }

        let max_help = (max_height - fixed_height - 2).max(1) as usize;
        if help_lines.len() > max_help {
            let start = help_lines.len() - max_help;
            help_lines = help_lines[start..].to_vec();
        }
        viewport = body_lines
            .len()
            .min((max_height - fixed_height - footer_rows(&help_lines)).max(1) as usize)
            .max(1);

        LoginLayout {
            dialog_width,
            content_width,
            viewport,
            title,
            body_lines,
            help_lines,
        }
    }

    fn help_pairs(&self, scrollable: bool) -> Vec<String> {
        let mut pairs: Vec<&str> = Vec::new();
        match self.step {
            LoginStep::Starting => pairs.extend_from_slice(&["Esc", "cancel"]),
            LoginStep::Authorizing => {
                pairs.extend_from_slice(&["o", "open", "c", "copy", "s", "save", "p", "plain"]);
                if scrollable {
                    pairs.extend_from_slice(&["↑/↓", "scroll"]);
                }
                pairs.extend_from_slice(&["Esc", "cancel"]);
            }
            LoginStep::Success | LoginStep::Error => {
                if scrollable {
                    pairs.extend_from_slice(&["↑/↓", "scroll"]);
                }
                pairs.extend_from_slice(&["Enter/Esc", "close"]);
            }
        }
        pairs.into_iter().map(String::from).collect()
    }

    fn render_help_lines(&self, width: i32, scrollable: bool) -> Vec<String> {
        let pairs = self.help_pairs(scrollable);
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

    fn handle_plain_copy_scroll_key(&mut self, msg: &KeyPressMsg) {
        let (_, url_lines, offset, visible) = self.plain_copy_layout();
        let max_offset = url_lines.len().saturating_sub(visible);
        if max_offset == 0 {
            self.plain_offset = 0;
            return;
        }
        if key::matches(msg, &[&self.keys.up]) {
            self.plain_offset = offset.saturating_sub(1);
        } else if key::matches(msg, &[&self.keys.down]) {
            self.plain_offset = (offset + 1).min(max_offset);
        } else if key::matches(msg, &[&self.keys.pgup]) {
            self.plain_offset = offset.saturating_sub(visible);
        } else if key::matches(msg, &[&self.keys.pgdown]) {
            self.plain_offset = (offset + visible).min(max_offset);
        } else if key::matches(msg, &[&self.keys.home]) {
            self.plain_offset = 0;
        } else if key::matches(msg, &[&self.keys.end]) {
            self.plain_offset = max_offset;
        }
    }

    fn plain_copy_width(&self) -> i32 {
        if self.base.width() > 0 {
            self.base.width()
        } else {
            LOGIN_DIALOG_MAX_WIDTH
        }
    }

    fn plain_copy_layout(&self) -> (i32, Vec<String>, usize, usize) {
        let width = self.plain_copy_width().max(1);
        let url_lines: Vec<String> = wrap_hard(&self.auth_url, width as usize)
            .split('\n')
            .map(String::from)
            .collect();
        let mut visible = url_lines.len();
        let screen_h = self.base.height();
        if screen_h > 0 {
            visible = visible.min((screen_h - 1).max(1) as usize);
        }
        let max_offset = url_lines.len().saturating_sub(visible);
        let offset = self.plain_offset.min(max_offset);
        (width, url_lines, offset, visible)
    }

    fn render_plain_copy(&self) -> String {
        let st = styles::current();
        let (width, url_lines, offset, visible) = self.plain_copy_layout();
        let mut rows = Vec::with_capacity(visible + 1);
        for seg in &url_lines[offset..offset + visible] {
            let pad = " ".repeat((width as usize).saturating_sub(ansi::string_width(seg)));
            rows.push(format!(
                "{}{}{}{}",
                ansi::set_hyperlink(&self.auth_url, &[LOGIN_AUTH_URL_HYPERLINK_ID]),
                st.info_style.render(seg),
                ansi::reset_hyperlink(&[]),
                st.base_style.render(&pad),
            ));
        }
        rows.push(self.render_plain_copy_help_line(width, offset, visible, url_lines.len()));
        rows.join("\n")
    }

    fn render_plain_copy_help_line(
        &self,
        width: i32,
        offset: usize,
        visible: usize,
        total: usize,
    ) -> String {
        let st = styles::current();
        let prefix = if self.copy_pending {
            format!("{}  ", st.muted_style.render("Copying…"))
        } else if self.copy_failed {
            format!("{}  ", st.warning_style.render("Copy failed"))
        } else if !self.copied_notice.is_empty() {
            format!("{}  ", st.success_style.render("Copied"))
        } else if total > visible {
            format!(
                "{}  ",
                st.muted_style
                    .render(&format!("{}-{}/{}", offset + 1, offset + visible, total))
            )
        } else {
            format!("{}  ", st.muted_style.render("Select URL"))
        };

        let keys: Vec<&str> = if total > visible {
            vec!["s", "save", "↑/↓", "", "p", "dialog", "Esc", "cancel"]
        } else {
            vec![
                "s", "save", "p", "dialog", "Esc", "cancel", "o", "open", "c", "copy",
            ]
        };
        let mut parts = Vec::with_capacity(keys.len() / 2);
        for pair in keys.chunks(2) {
            let mut part = st.highlight_white_style.render(pair[0]);
            if !pair[1].is_empty() {
                part.push(' ');
                part.push_str(&st.secondary_style.render(pair[1]));
            }
            parts.push(part);
        }
        let line = ansi::truncate(
            &format!("{prefix}{}", parts.join(" ")),
            width.max(0) as usize,
            "…",
        );
        let pad = " ".repeat((width as usize).saturating_sub(ansi::string_width(&line)));
        format!("{line}{}", st.base_style.render(&pad))
    }

    fn render_body(&self, width: i32) -> String {
        match self.step {
            LoginStep::Starting => self.render_starting_body(width),
            LoginStep::Authorizing => self.render_authorizing_body(width),
            LoginStep::Success => self.render_success_body(width),
            LoginStep::Error => self.render_error_body(width),
        }
    }

    fn spinner_glyph(&self) -> String {
        let frames = animation::CHAT.frames();
        if frames.is_empty() {
            "⠋".to_string()
        } else {
            frames
                .get(self.frame % frames.len())
                .unwrap_or("⠋")
                .to_string()
        }
    }

    fn render_starting_body(&self, width: i32) -> String {
        styles::current()
            .info_style
            .clone()
            .width(width.max(0) as usize)
            .render(&format!(
                "{} Starting local sign-in callback…",
                self.spinner_glyph()
            ))
    }

    fn render_authorizing_body(&self, width: i32) -> String {
        let st = styles::current();
        let w = width.max(0) as usize;
        let mut c = new_content(width);
        if !self.save_notice.is_empty() {
            c.add_content(&st.info_style.clone().width(w).render(&self.save_notice));
        }
        c.add_content(&st.info_style.clone().width(w).render(&format!(
            "{} Waiting for sign-in to complete…",
            self.spinner_glyph()
        )));

        if self.was_signed_in {
            c.add_content(
                &st.warning_style.clone().width(w).render(
                    "Warning: replaces shared login for all tabs & processes (Esc cancels).",
                ),
            );
        } else if self.status.corrupt || self.status.unreadable {
            c.add_content(&st.warning_style.clone().width(w).render(
                "Warning: replaces unreadable shared login for all tabs & processes (Esc cancels).",
            ));
        } else {
            c.add_content(
                &st.muted_style
                    .clone()
                    .width(w)
                    .render("Shared login applies to all tabs & processes using this config dir."),
            );
        }

        c.add_content(
            &st.muted_style
                .clone()
                .width(w)
                .render("Authorization URL (not saved to history):"),
        )
        .add_content(&render_hyperlinked_url(&self.auth_url, width))
        .add_space();

        if self.browser_failed && !self.browser_notice.is_empty() {
            c.add_content(
                &st.warning_style
                    .clone()
                    .width(w)
                    .render(&self.browser_notice),
            );
        } else if !self.browser_notice.is_empty() {
            c.add_content(
                &st.dialog_content_style
                    .clone()
                    .width(w)
                    .render(&self.browser_notice),
            );
        } else {
            c.add_content(&st.dialog_content_style.clone().width(w).render(
                "Press o to open in your browser, c to copy, p for plain view, or s to save the complete URL.",
            ));
        }

        if !self.copied_notice.is_empty() {
            let style = if self.copy_failed {
                &st.warning_style
            } else if self.copy_pending {
                &st.muted_style
            } else {
                &st.success_style
            };
            c.add_content(&style.clone().width(w).render(&self.copied_notice));
        }

        if self.status.env_override_active {
            c.add_space().add_content(&st.warning_style.clone().width(w).render(
                "Note: An explicit token (CHATGPT_OAUTH_TOKEN or token_key) may take precedence over this stored login.",
            ));
        }

        if self.was_signed_in && !self.status.account_label.is_empty() {
            c.add_space().add_content(&st.muted_style.clone().width(w).render(&format!(
                "Currently signed in as {}. Other conversations using the same config directory switch on their next stored-login request unless you cancel with Esc.",
                sanitize_terminal_text(&self.status.account_label)
            )));
        } else if self.was_signed_in {
            c.add_space().add_content(&st.muted_style.clone().width(w).render(
                "Other conversations using the same config directory switch on their next stored-login request unless you cancel with Esc.",
            ));
        }

        if !self.provider.callback_note.is_empty() {
            c.add_space().add_content(
                &st.muted_style
                    .clone()
                    .width(w)
                    .render(&self.provider.callback_note),
            );
        }
        c.build()
    }

    fn render_success_body(&self, width: i32) -> String {
        let st = styles::current();
        let w = width.max(0) as usize;
        let headline = if !self.outcome.account_label.is_empty() {
            format!(
                "✓ Signed in as {}.",
                sanitize_terminal_text(&self.outcome.account_label)
            )
        } else if !self.provider.name.is_empty() {
            format!("✓ Signed in to {}.", self.provider.name)
        } else {
            "✓ Signed in.".to_string()
        };

        let mut c = new_content(width);
        c.add_content(&st.success_style.clone().width(w).render(&headline))
            .add_space();

        if self.status.env_override_active {
            c.add_content(&st.warning_style.clone().width(w).render(
                "Credentials were saved locally. Note: An explicit token (CHATGPT_OAUTH_TOKEN or token_key) may take precedence over this stored login.",
            ));
        } else if self.was_signed_in {
            c.add_content(&st.dialog_content_style.clone().width(w).render(
                "Stored credentials were replaced and take effect on the next request using the stored login (unless overridden by CHATGPT_OAUTH_TOKEN or a model's token_key).",
            ));
        } else if !self.provider.effect_note.is_empty() {
            c.add_content(
                &st.dialog_content_style
                    .clone()
                    .width(w)
                    .render(&self.provider.effect_note),
            );
        } else {
            c.add_content(&st.dialog_content_style.clone().width(w).render(
                "Credentials were saved locally and take effect on the next request using the stored login (unless overridden by CHATGPT_OAUTH_TOKEN or a model's token_key).",
            ));
        }
        c.build()
    }

    fn render_error_body(&self, width: i32) -> String {
        let st = styles::current();
        let w = width.max(0) as usize;
        let err_text = match &self.err {
            Some(e) => sanitize_terminal_text(&e.to_string()),
            None => "unknown error".to_string(),
        };

        let mut c = new_content(width);
        c.add_content(
            &st.error_style
                .clone()
                .width(w)
                .render(&format!("✗ Sign-in failed: {err_text}")),
        )
        .add_space();

        if self.was_signed_in {
            c.add_content(
                &st.dialog_content_style
                    .clone()
                    .width(w)
                    .render("Your existing stored credentials were not modified."),
            );
        } else {
            c.add_content(
                &st.dialog_content_style
                    .clone()
                    .width(w)
                    .render("No credentials were saved."),
            );
        }
        c.build()
    }
}

struct LoginLayout {
    dialog_width: i32,
    content_width: i32,
    viewport: usize,
    title: String,
    body_lines: Vec<String>,
    help_lines: Vec<String>,
}

impl LoginLayout {
    fn dialog_height(&self) -> i32 {
        let st = styles::current();
        let pad = st.dialog_style.get_padding();
        let v_frame = (st.dialog_style.get_vertical_border_size() + pad[0] + pad[2]) as i32;
        let footer = if self.help_lines.is_empty() {
            0
        } else {
            1 + self.help_lines.len() as i32
        };
        self.viewport as i32 + v_frame + lipgloss::height(&self.title) as i32 + 1 + footer
    }
}

pub(crate) fn footer_rows(help_lines: &[String]) -> i32 {
    if help_lines.is_empty() {
        0
    } else {
        1 + help_lines.len() as i32
    }
}

fn build_cancel_notice(
    provider_name: &str,
    was_signed_in: bool,
    outcome: &LoginOutcome,
    err: Option<&AuthError>,
    on_success: Option<Cmd>,
    on_discard: Option<Cmd>,
) -> Cmd {
    if matches!(err, Some(AuthError::Canceled)) {
        let mut msg = format!("{provider_name} sign-in cancelled.");
        if was_signed_in {
            msg.push_str(" Existing credentials were not changed.");
        }
        let n = notification::info_cmd(msg);
        return match on_discard {
            Some(d) => tea::sequence(vec![n, d]),
            None => n,
        };
    }
    if let Some(e) = err {
        let msg = format!(
            "{provider_name} sign-in failed: {}",
            sanitize_terminal_text(&e.to_string())
        );
        let n = notification::error_cmd(msg);
        return match on_discard {
            Some(d) => tea::sequence(vec![n, d]),
            None => n,
        };
    }
    let msg = if outcome.account_label.is_empty() {
        format!("{provider_name} sign-in completed before cancellation; stored credentials were updated.")
    } else {
        format!(
            "{provider_name} sign-in completed as {} before cancellation; stored credentials were updated.",
            sanitize_terminal_text(&outcome.account_label)
        )
    };
    let n = notification::success_cmd(msg);
    match on_success {
        Some(s) => tea::sequence(vec![n, s]),
        None => n,
    }
}

fn write_login_url(ctx: &Context, auth_url: &str) -> Result<String, String> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    if ctx.is_cancelled() {
        return Err("context canceled".to_string());
    }
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let mut path = None;
    let mut file = None;
    for _ in 0..32 {
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = dir.join(format!("docker-login-{pid}-{seq}.txt"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => {
                path = Some(candidate);
                file = Some(f);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    let (mut file, path) = match (file, path) {
        (Some(f), Some(p)) => (f, p),
        _ => return Err("failed to create temp file for login url".to_string()),
    };
    file.write_all(auth_url.as_bytes())
        .map_err(|e| e.to_string())?;
    let path_str = path.to_string_lossy().into_owned();
    let path_cleanup = path;
    let ctx_clone = ctx.clone();
    std::thread::spawn(move || {
        while !ctx_clone.is_cancelled() {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = std::fs::remove_file(path_cleanup);
    });
    Ok(path_str)
}

pub(crate) fn sanitize_terminal_text(s: &str) -> String {
    let stripped = ansi::strip(s);
    stripped
        .chars()
        .map(|c| {
            let code = c as u32;
            if code < 0x20 || (0x7f..=0x9f).contains(&code) {
                ' '
            } else {
                c
            }
        })
        .collect()
}

fn render_hyperlinked_url(url: &str, width: i32) -> String {
    let st = styles::current();
    wrap_hard(url, width.max(0) as usize)
        .split('\n')
        .map(|seg| {
            format!(
                "{}{}{}",
                ansi::set_hyperlink(url, &[LOGIN_AUTH_URL_HYPERLINK_ID]),
                st.info_style.render(seg),
                ansi::reset_hyperlink(&[])
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn wrap_hard(s: &str, width: usize) -> String {
    if width == 0 || s.chars().count() <= width {
        return s.to_string();
    }
    let runes: Vec<char> = s.chars().collect();
    let mut b = String::new();
    for (idx, chunk) in runes.chunks(width).enumerate() {
        if idx > 0 {
            b.push('\n');
        }
        for &c in chunk {
            b.push(c);
        }
    }
    b
}

impl Sizeable for LoginDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for LoginDialog {
    fn init(&mut self) -> Cmd {
        self.start()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        if self.closed {
            if let Some(started) = msg.downcast_ref::<LoginStartedMsg>() {
                if started.owner == self.owner_id() {
                    if let Some(flow) = &started.flow {
                        let f = Arc::clone(flow);
                        std::thread::spawn(move || {
                            let _ = f.close();
                        });
                    }
                }
            }
            return Cmd::none();
        }

        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(k);
            if !quit.is_none() {
                self.close_inner();
                return quit;
            }
        }

        if !self.fixed_position() {
            let (handled, cmd) = self.scrollview.update(&msg);
            if handled {
                return cmd;
            }
        }

        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            let cmd = self.set_size(ws.width, ws.height);
            if self.fixed_position() {
                let (_, _, offset, _) = self.plain_copy_layout();
                self.plain_offset = offset;
            }
            return cmd;
        }
        if let Some(started) = msg.downcast_ref::<LoginStartedMsg>() {
            if started.owner != self.owner_id() {
                return Cmd::none();
            }
            if self.step != LoginStep::Starting {
                if let Some(flow) = &started.flow {
                    let f = Arc::clone(flow);
                    std::thread::spawn(move || {
                        let _ = f.close();
                    });
                }
                return Cmd::none();
            }
            if let Some(ref err) = started.err {
                let _ = self.cancel_active();
                if matches!(err, AuthError::Canceled) {
                    self.closed = true;
                    return self.close_with_cancel_notice();
                }
                self.step = LoginStep::Error;
                self.err = Some(err.clone());
                self.scrollview.set_scroll_offset(0);
                return Cmd::none();
            }
            let Some(flow) = started.flow.clone() else {
                let _ = self.cancel_active();
                self.step = LoginStep::Error;
                self.err = Some(AuthError::Other(
                    "login provider returned no flow".to_string(),
                ));
                self.scrollview.set_scroll_offset(0);
                return Cmd::none();
            };
            let wait_ctx = match &self.flow_ctx {
                Some(c) => c.clone(),
                None => {
                    let c = self.ctx.child();
                    self.flow_ctx = Some(c.clone());
                    self.cancel = Some(c.clone());
                    c
                }
            };
            self.auth_url = flow.auth_url();
            self.flow = Some(Arc::clone(&flow));
            self.step = LoginStep::Authorizing;
            self.scrollview.set_scroll_offset(0);
            return self.wait_for_flow(flow, wait_ctx);
        }
        if let Some(completed) = msg.downcast_ref::<LoginCompletedMsg>() {
            if completed.owner != self.owner_id()
                || !matches!(self.step, LoginStep::Starting | LoginStep::Authorizing)
            {
                return Cmd::none();
            }
            if let Some(c) = self.cancel.take() {
                c.cancel.cancel();
            }
            self.flow_ctx = None;
            self.active_slot = None;
            if let Some(flow) = self.flow.take() {
                let _ = flow.close();
            }
            self.auth_url.clear();
            self.set_plain_copy(false);
            self.browser_notice.clear();
            self.browser_failed = false;
            self.copied_notice.clear();
            self.copy_pending = false;
            self.copy_failed = false;
            self.save_notice.clear();
            self.scrollview.set_scroll_offset(0);

            if let Some(ref err) = completed.err {
                if matches!(err, AuthError::Canceled) {
                    self.closed = true;
                    return self.close_with_cancel_notice();
                }
                self.step = LoginStep::Error;
                self.err = Some(err.clone());
                return Cmd::none();
            }
            self.outcome = completed.outcome.clone();
            self.refresh_status();
            self.step = LoginStep::Success;
            return Cmd::none();
        }
        if let Some(browser) = msg.downcast_ref::<LoginBrowserOpenedMsg>() {
            if browser.owner != self.owner_id() || self.step != LoginStep::Authorizing {
                return Cmd::none();
            }
            if let Some(ref err) = browser.err {
                self.browser_failed = true;
                self.browser_notice = format!(
                    "Could not launch browser ({}). Copy the URL with c, or save it with s.",
                    sanitize_terminal_text(&err.to_string())
                );
            } else {
                self.browser_failed = false;
                self.browser_notice = "Browser launch requested. Complete sign-in there and return here, or copy the URL with c.".to_string();
            }
            return Cmd::none();
        }
        if let Some(saved) = msg.downcast_ref::<LoginURLSavedMsg>() {
            if saved.owner != self.owner_id() || self.step != LoginStep::Authorizing {
                return Cmd::none();
            }
            self.set_plain_copy(false);
            self.scrollview.set_scroll_offset(0);
            if let Some(ref err) = saved.err {
                self.save_notice = format!("Could not save URL: {}", sanitize_terminal_text(err));
            } else if self.base.height() < 12 {
                let name = std::path::Path::new(&saved.path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| saved.path.clone());
                self.save_notice = format!("{name}\nIn your temporary directory.");
            } else {
                self.save_notice = format!("URL saved for this sign-in: {:?}", saved.path);
            }
            return Cmd::none();
        }
        if let Some(copied) = msg.downcast_ref::<LoginClipboardCopiedMsg>() {
            if copied.owner != self.owner_id() || self.step != LoginStep::Authorizing {
                return Cmd::none();
            }
            self.copy_pending = false;
            if let Some(ref err) = copied.err {
                self.copy_failed = true;
                self.copied_notice = format!(
                    "Requested terminal copy (OSC 52); local clipboard unavailable ({}). Press s to save the complete URL.",
                    sanitize_terminal_text(err)
                );
                self.set_plain_copy(true);
            } else {
                self.copy_failed = false;
                self.copied_notice = "Authorization URL copied to clipboard.".to_string();
            }
            return Cmd::none();
        }
        if let Some(tick) = msg.downcast_ref::<LoginTickMsg>() {
            if tick.owner != self.owner_id() {
                return Cmd::none();
            }
            if matches!(self.step, LoginStep::Starting | LoginStep::Authorizing) {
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
        if self.fixed_position() {
            return self.render_plain_copy();
        }

        let l = self.layout();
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
        if !l.help_lines.is_empty() {
            parts.push(String::new());
            parts.extend(l.help_lines);
        }
        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        let joined = lipgloss::join_vertical(Position::Left, &refs);
        st.dialog_style
            .clone()
            .width(l.dialog_width.max(0) as usize)
            .render(&joined)
    }
}

impl Dialog for LoginDialog {
    fn position(&mut self) -> (i32, i32) {
        if self.fixed_position() {
            let (_, _, _, visible) = self.plain_copy_layout();
            let height = visible as i32 + 1;
            return (((self.base.height() - height) / 2).max(0), 0);
        }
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
        if self.fixed_position() {
            None
        } else {
            Some(&mut self.scrollview)
        }
    }

    fn fixed_position(&self) -> bool {
        self.step == LoginStep::Authorizing && self.plain_copy
    }

    fn uses_native_text_selection(&self) -> bool {
        self.fixed_position()
    }

    fn is_login_dialog(&self) -> bool {
        true
    }

    fn close(&mut self) {
        self.close_inner();
    }
}
