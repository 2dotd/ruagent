//! Port of `docker-agent/pkg/tui/login.go`: the ChatGPT provider behind
//! `/login` and `/logout`, and the root handlers that open those dialogs.

use std::any::Any;
use std::future::Future;
use std::sync::{Arc, OnceLock};

use ruagent_core::context::Context;
use ruagent_platform::chatgpt::{self, CredentialsFingerprint, LoginResult, LoginSession};

use crate::components::notification;
use crate::core::cmd_handler;
use crate::dialog::common::dialog::OpenDialogMsg;
use crate::dialog::{
    new_login_dialog, new_logout_dialog, AuthError, LoginFlow, LoginOutcome, LoginProvider,
    LoginStatus,
};
use crate::messages::{OpenLoginDialogMsg, OpenLogoutDialogMsg};
use crate::tea::{Cmd, Msg};

use super::model::AppModel;

const CHATGPT_CALLBACK_NOTE: &str = "Callback listens on http://localhost:1455/auth/callback on this host. Browser launch is optional, but in SSH sessions the browser completing sign-in must be able to reach localhost:1455 (for example via port forwarding).";
const CHATGPT_EFFECT_NOTE: &str = "Credentials are saved locally and take effect on the next request using the stored ChatGPT login (unless overridden by CHATGPT_OAUTH_TOKEN or a model's token_key).";
const SANDBOX_CALLBACK_NOTE: &str = "From the browser host, forward localhost:1455 to 127.0.0.1:1455 in the sandbox over SSH, then copy and open the authorization URL.";

/// The chatgpt store and login session are async; the dialog drives them
/// from blocking command threads. One long-lived runtime keeps the OAuth
/// callback listener alive between `start` and `wait`.
fn auth_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("auth runtime")
    })
}

/// Runs `fut` to completion from any thread, including tokio workers.
fn block_on<F>(fut: F) -> F::Output
where
    F: Future + Send,
    F::Output: Send,
{
    std::thread::scope(|s| s.spawn(|| auth_runtime().block_on(fut)).join())
        .expect("auth task panicked")
}

fn auth_error(err: chatgpt::Error) -> AuthError {
    if chatgpt::is_cancelled(&err) {
        AuthError::Canceled
    } else if chatgpt::is_credentials_changed(&err) {
        AuthError::CredentialsChanged
    } else {
        AuthError::Other(err.to_string())
    }
}

/// Go `chatgptLoginFlow`: adapts a login session to the dialog's flow.
struct ChatgptLoginFlow {
    session: Arc<LoginSession>,
}

impl LoginFlow for ChatgptLoginFlow {
    fn auth_url(&self) -> String {
        self.session.auth_url.clone()
    }

    fn open_browser(&self, ctx: &Context) -> Result<(), AuthError> {
        block_on(self.session.open_browser(ctx)).map_err(auth_error)
    }

    fn wait(&self, ctx: &Context) -> Result<LoginOutcome, AuthError> {
        login_outcome(block_on(self.session.wait(ctx)))
    }

    fn cancel(&self) -> Result<LoginOutcome, AuthError> {
        login_outcome(block_on(self.session.cancel()))
    }

    fn close(&self) -> Result<(), AuthError> {
        block_on(self.session.close()).map_err(auth_error)
    }
}

fn login_outcome(
    (result, err): (Option<LoginResult>, Option<chatgpt::Error>),
) -> Result<LoginOutcome, AuthError> {
    if let Some(err) = err {
        return Err(auth_error(err));
    }
    Ok(LoginOutcome {
        account_label: result
            .map(|r| format_account_label(&r.email, &r.plan))
            .unwrap_or_default(),
    })
}

/// Go `formatChatGPTAccountLabel`.
pub(crate) fn format_account_label(email: &str, plan: &str) -> String {
    match (email.trim(), plan.trim()) {
        ("", "") => String::new(),
        (email, "") => email.to_string(),
        ("", plan) => format!("{plan} plan"),
        (email, plan) => format!("{email} ({plan})"),
    }
}

/// Go `chatgptProcessEnvOverrideActive`.
fn env_override_active() -> bool {
    ruagent_platform::environment::lookup_names(chatgpt::TOKEN_ENV_VAR)
        .iter()
        .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
}

/// Go `chatgptLoginStatusFor`: reads the persisted snapshot without waiting
/// on an in-flight token refresh.
fn chatgpt_login_status(active_model_uses_chatgpt: bool) -> LoginStatus {
    let mut status = LoginStatus {
        env_override_active: env_override_active(),
        active_model_uses_provider: active_model_uses_chatgpt,
        credentials_path: chatgpt::credentials_path_public()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default(),
        ..Default::default()
    };
    let (creds, fp) = block_on(chatgpt::load_snapshot_with_fingerprint());
    status.has_stored_file = fp.exists;
    status.unreadable = fp.unreadable;
    let unreadable = fp.unreadable;
    status.fingerprint = Some(Arc::new(fp));
    match creds {
        Ok(c) => {
            status.signed_in = true;
            status.account_label = format_account_label(&c.email, &c.plan);
        }
        // Unreadable files fail closed through `status.unreadable`.
        Err(_) if unreadable => {}
        Err(err) if !chatgpt::is_not_logged_in(&err) => status.corrupt = true,
        Err(_) => {}
    }
    status
}

/// Go `defaultAuthProviders`.
fn default_auth_providers(active_model_uses_chatgpt: bool) -> Vec<LoginProvider> {
    vec![LoginProvider {
        id: chatgpt::PROVIDER_NAME.to_string(),
        name: "ChatGPT".to_string(),
        callback_note: CHATGPT_CALLBACK_NOTE.to_string(),
        effect_note: CHATGPT_EFFECT_NOTE.to_string(),
        status: Some(Arc::new(move || {
            chatgpt_login_status(active_model_uses_chatgpt)
        })),
        start: Some(Arc::new(|ctx: &Context| {
            let session = block_on(chatgpt::start_login(ctx)).map_err(auth_error)?;
            Ok(Arc::new(ChatgptLoginFlow { session }) as Arc<dyn LoginFlow>)
        })),
        logout: Some(Arc::new(
            |ctx: &Context, expected: Option<Arc<dyn Any + Send + Sync>>| {
                let fp = expected.and_then(|e| e.downcast::<CredentialsFingerprint>().ok());
                block_on(chatgpt::logout_if_matches_context(ctx, fp.as_deref())).map_err(auth_error)
            },
        )),
    }]
}

impl AppModel {
    /// Handles `/login` and `/logout`; gives other messages back.
    pub(crate) fn handle_login_msg(&mut self, msg: Msg) -> Result<Cmd, Msg> {
        if let Some(open) = msg.downcast_ref::<OpenLoginDialogMsg>() {
            return Ok(self.open_login_dialog(&open.provider, Vec::new()));
        }
        if let Some(open) = msg.downcast_ref::<OpenLogoutDialogMsg>() {
            return Ok(self.open_logout_dialog(&open.provider, None));
        }
        Err(msg)
    }

    /// Go `loginProviders`.
    fn login_providers(&self) -> Vec<LoginProvider> {
        if let Some(f) = &self.login_providers_fn {
            return f();
        }
        let model = self.application.current_agent_model(&self.ctx());
        default_auth_providers(model.trim().to_lowercase().starts_with("chatgpt/"))
    }

    /// Go `handleOpenLoginDialog`.
    pub(crate) fn open_login_dialog(
        &mut self,
        provider_arg: &str,
        opts: Vec<crate::dialog::LoginDialogOption>,
    ) -> Cmd {
        if self.cassette_mode {
            return notification::info_cmd(
                "/login is disabled during session recording and cassette replay.",
            );
        }
        if self.application.is_remote_runtime() {
            return notification::info_cmd("/login only stores local credentials on this machine and cannot authenticate a remote runtime session.");
        }
        if self.dialog_mgr.has_dialog(&|d| d.is_login_dialog()) {
            return Cmd::none();
        }
        if self.dialog_mgr.has_dialog(&|d| d.is_logout_dialog()) {
            return notification::info_cmd(
                "Finish or cancel the active /logout dialog before running /login.",
            );
        }
        let providers = self.login_providers();
        let Some(mut selected) = select_provider(&providers, provider_arg) else {
            if providers.is_empty() {
                return notification::error_cmd("No interactive login providers are available.");
            }
            let supported: Vec<&str> = providers.iter().map(|p| p.id.as_str()).collect();
            return notification::error_cmd(format!(
                "Unsupported login provider {:?} (supported: {})",
                provider_arg.trim(),
                supported.join(", ")
            ));
        };
        if ruagent_platform::environment::in_sandbox() {
            selected.callback_note = SANDBOX_CALLBACK_NOTE.to_string();
        }
        cmd_handler(OpenDialogMsg {
            model: new_login_dialog(self.login_context(), selected, opts),
            originating_event: None,
        })
    }

    /// Go `handleOpenLogoutDialog`: only providers that can sign out.
    pub(crate) fn open_logout_dialog(
        &mut self,
        provider_arg: &str,
        after_success: Option<Cmd>,
    ) -> Cmd {
        if self.cassette_mode {
            return notification::info_cmd(
                "/logout is disabled during session recording and cassette replay.",
            );
        }
        if self.application.is_remote_runtime() {
            return notification::info_cmd("/logout only removes local credentials on this machine and cannot sign out a remote runtime session.");
        }
        if self.dialog_mgr.has_dialog(&|d| d.is_logout_dialog()) {
            return Cmd::none();
        }
        if self.dialog_mgr.has_dialog(&|d| d.is_login_dialog()) {
            return notification::info_cmd(
                "Finish or cancel the active /login flow before running /logout.",
            );
        }
        let providers = self.login_providers();
        let supported: Vec<&str> = providers
            .iter()
            .filter(|p| p.logout.is_some())
            .map(|p| p.id.as_str())
            .collect();
        let requested = provider_arg.trim();
        let selected = if requested.is_empty() {
            match providers.iter().find(|p| p.logout.is_some()) {
                Some(p) => p.clone(),
                None => return notification::error_cmd("No sign-out providers are available."),
            }
        } else {
            match providers
                .iter()
                .find(|p| p.id.eq_ignore_ascii_case(requested))
            {
                None if supported.is_empty() => {
                    return notification::error_cmd(format!(
                    "Unsupported logout provider {requested:?} (no sign-out providers available)"
                ))
                }
                None => {
                    return notification::error_cmd(format!(
                        "Unsupported logout provider {requested:?} (supported: {})",
                        supported.join(", ")
                    ))
                }
                Some(p) if p.logout.is_none() => {
                    return notification::error_cmd(format!(
                        "Sign-out is not supported for provider {:?}",
                        p.id
                    ))
                }
                Some(p) => p.clone(),
            }
        };
        cmd_handler(OpenDialogMsg {
            model: new_logout_dialog(
                self.login_context(),
                selected,
                after_success
                    .map(|c| vec![crate::dialog::with_logout_success_command(c)])
                    .unwrap_or_default(),
            ),
            originating_event: None,
        })
    }
}

impl AppModel {
    /// Go `loginContext`: cancelled on managed shutdown so /login flows
    /// release their callback listener.
    pub(crate) fn login_context(&self) -> Context {
        self.login_ctx.clone()
    }

    /// Go `rejectAuthDialogOpen`: mutual exclusion between /login and
    /// /logout at dialog insertion time.
    pub(crate) fn reject_auth_dialog_open(
        &mut self,
        model: &mut dyn crate::dialog::common::dialog::Dialog,
    ) -> Option<Cmd> {
        let notice = if crate::dialog::is_login_dialog(model)
            && self.dialog_mgr.has_dialog(&|d| d.is_logout_dialog())
        {
            notification::info_cmd(
                "Finish or cancel the active /logout dialog before running /login.",
            )
        } else if crate::dialog::is_logout_dialog(model)
            && self.dialog_mgr.has_dialog(&|d| d.is_login_dialog())
        {
            notification::info_cmd(
                "Finish or cancel the active /login flow before running /logout.",
            )
        } else if !self
            .dialog_mgr
            .has_dialog(&|d| d.is_login_dialog() || d.is_logout_dialog())
        {
            return None;
        } else {
            Cmd::none()
        };
        Some(crate::tea::sequence(vec![
            notice,
            crate::dialog::discard_auth_dialog(model),
        ]))
    }
}

/// First provider by default; otherwise a case-insensitive ID match.
fn select_provider(providers: &[LoginProvider], requested: &str) -> Option<LoginProvider> {
    let requested = requested.trim();
    if requested.is_empty() {
        return providers.first().cloned();
    }
    providers
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(requested))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_label_formats() {
        assert_eq!("a@b.c (plus)", format_account_label(" a@b.c ", "plus"));
        assert_eq!("a@b.c", format_account_label("a@b.c", ""));
        assert_eq!("pro plan", format_account_label("", "pro"));
        assert_eq!("", format_account_label(" ", " "));
    }

    #[test]
    fn provider_selection_is_case_insensitive() {
        let providers = vec![LoginProvider {
            id: "chatgpt".into(),
            ..Default::default()
        }];
        assert_eq!("chatgpt", select_provider(&providers, "").unwrap().id);
        assert_eq!(
            "chatgpt",
            select_provider(&providers, " ChatGPT ").unwrap().id
        );
        assert!(select_provider(&providers, "github").is_none());
        assert!(select_provider(&[], "").is_none());
    }
}
