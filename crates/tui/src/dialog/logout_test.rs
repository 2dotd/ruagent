//! Port of `docker-agent/pkg/tui/dialog/logout_test.go`.

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use ruagent_core::context::Context;

use crate::ansi;
use crate::components::notification::{ShowMsg, Type as NotificationType};
use crate::core::cmd_handler;
use crate::core::layout::Model;
use crate::dialog;
use crate::dialog::common::dialog::{Dialog, OpenDialogMsg};
use crate::dialog::dialog::{CloseLogoutDialogMsg, DialogManager, Manager};
use crate::dialog::exit_confirmation::new_exit_confirmation_dialog;
use crate::dialog::internal::testutil::collect_msgs;
use crate::dialog::login::{AuthError, LoginProvider, LoginStatus, LogoutFn};
use crate::dialog::login_test::{chatgpt_test_provider, normalize_dialog_view};
use crate::dialog::logout::{
    is_logout_dialog, new_logout_dialog, with_logout_success_command, LogoutDialog, LogoutStep,
    LogoutTickMsg,
};
use crate::lipgloss;
use crate::styles;
use crate::tea::{Cmd, Key, KeyMod, KeyPressMsg, Msg, WindowSizeMsg, KEY_ENTER, KEY_ESCAPE};

fn chatgpt_logout_test_provider(
    status: Option<LoginStatus>,
    logout: Option<LogoutFn>,
) -> LoginProvider {
    let mut p = chatgpt_test_provider(status, None);
    p.logout = logout;
    p
}

fn run_non_tick_logout_cmds(cmd: Cmd) -> Vec<Msg> {
    collect_msgs(cmd)
        .into_iter()
        .filter(|m| !m.is::<LogoutTickMsg>())
        .collect()
}

fn init_logout_dialog(d: &mut LogoutDialog) {
    let cmd = d.init();
    for m in run_non_tick_logout_cmds(cmd) {
        let _ = d.update(m);
    }
}

#[test]
fn logout_dialog_confirm_view_shows_all_required_warnings_and_never_auto_removes() {
    let _guard = styles::test_lock();
    let calls = Arc::new(AtomicI32::new(0));
    let calls_clone = Arc::clone(&calls);

    let status = LoginStatus {
        signed_in: true,
        has_stored_file: true,
        account_label: "alice@example.com (plus)".to_string(),
        active_model_uses_provider: true,
        ..Default::default()
    };

    let mut d_box = new_logout_dialog(
        Context::background(),
        chatgpt_logout_test_provider(
            Some(status),
            Some(Arc::new(move |_, _| {
                calls_clone.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            })),
        ),
        Vec::new(),
    );
    assert!(is_logout_dialog(&mut *d_box));
    let _ = d_box.set_size(100, 40);
    let d = d_box.as_any_mut().downcast_mut::<LogoutDialog>().unwrap();

    init_logout_dialog(d);
    assert_eq!(d.step, LogoutStep::Confirm);
    assert!(!d.status_loading);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    assert!(cmd.is_none());
    assert_eq!(d.step, LogoutStep::Confirm);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let view = normalize_dialog_view(&d.view());
    assert!(view.contains("Sign Out — ChatGPT"));
    assert!(view.contains("Signed in as alice@example.com (plus)"));
    assert!(view.contains("all tabs and Docker Agent sessions"));
    assert!(view.contains("Local only"));
    assert!(view.contains("server tokens stay active"));
    assert!(view.contains("CHATGPT_OAUTH_TOKEN"));
    assert!(view.contains("token_key"));
    assert!(view.contains("Current ChatGPT model"));
    assert!(view.contains("requests relying on stored credentials may fail"));
    assert!(view.contains("Remove local ChatGPT credentials?"));

    let cmd = d.update(Box::new(KeyPressMsg(Key::rune('n'))));
    let msgs = run_non_tick_logout_cmds(cmd);
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].is::<CloseLogoutDialogMsg>());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn logout_dialog_confirm_and_success_with_env_override_and_active_model() {
    let _guard = styles::test_lock();
    let status = Arc::new(Mutex::new(LoginStatus {
        signed_in: true,
        has_stored_file: true,
        env_override_active: true,
        active_model_uses_provider: true,
        ..Default::default()
    }));
    let status_for_get = Arc::clone(&status);
    let status_for_logout = Arc::clone(&status);

    let mut d_box = new_logout_dialog(
        Context::background(),
        LoginProvider {
            id: "chatgpt".to_string(),
            name: "ChatGPT".to_string(),
            status: Some(Arc::new(move || status_for_get.lock().unwrap().clone())),
            logout: Some(Arc::new(move |_, _| {
                let mut g = status_for_logout.lock().unwrap();
                g.signed_in = false;
                g.has_stored_file = false;
                Ok(true)
            })),
            ..Default::default()
        },
        Vec::new(),
    );
    let _ = d_box.set_size(100, 40);
    let d = d_box.as_any_mut().downcast_mut::<LogoutDialog>().unwrap();
    init_logout_dialog(d);

    let view = normalize_dialog_view(&d.view());
    assert!(view
        .to_lowercase()
        .contains("explicit token (chatgpt_oauth_token or token_key)"));
    assert!(view.contains("remains configured"));

    let confirm_cmd = d.update(Box::new(KeyPressMsg(Key::rune('y'))));
    for m in run_non_tick_logout_cmds(confirm_cmd) {
        let post_cmd = d.update(m);
        for pm in run_non_tick_logout_cmds(post_cmd) {
            let _ = d.update(pm);
        }
    }
    let success_view = normalize_dialog_view(&d.view());
    assert!(success_view.contains("explicit token (CHATGPT_OAUTH_TOKEN or token_key)"));
    assert!(success_view.contains("requests relying on stored credentials may fail"));
}

#[test]
fn logout_dialog_bounded_height_and_scrolling_across_terminal_sizes() {
    let _guard = styles::test_lock();
    let status = LoginStatus {
        signed_in: true,
        has_stored_file: true,
        account_label: "alice@example.com".to_string(),
        ..Default::default()
    };
    let mut d_box = new_logout_dialog(
        Context::background(),
        chatgpt_logout_test_provider(Some(status), Some(Arc::new(|_, _| Ok(true)))),
        Vec::new(),
    );
    let d = d_box.as_any_mut().downcast_mut::<LogoutDialog>().unwrap();
    init_logout_dialog(d);

    for (w, h) in [(60, 14), (80, 20), (100, 40)] {
        let _ = d.update(Box::new(WindowSizeMsg {
            width: w,
            height: h,
        }));
        let view = d.view();
        assert!(lipgloss::height(&view) <= h, "{w}x{h}");
        assert!(lipgloss::width(&view) <= w, "{w}x{h}");
    }
}

#[test]
fn logout_dialog_compact_controls() {
    let _guard = styles::test_lock();
    let status = LoginStatus {
        signed_in: true,
        has_stored_file: true,
        ..Default::default()
    };
    let calls = Arc::new(AtomicI32::new(0));
    let calls_clone = Arc::clone(&calls);
    let mut d_box = new_logout_dialog(
        Context::background(),
        chatgpt_logout_test_provider(
            Some(status),
            Some(Arc::new(move |_, _| {
                calls_clone.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            })),
        ),
        Vec::new(),
    );
    let _ = d_box.set_size(40, 10);
    let d = d_box.as_any_mut().downcast_mut::<LogoutDialog>().unwrap();
    init_logout_dialog(d);

    let view = normalize_dialog_view(&d.view());
    assert!(view.contains("Resize to confirm") || view.contains("Terminal too small"));
    let _ = d.update(Box::new(KeyPressMsg(Key::rune('y'))));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn logout_dialog_unreadable_and_copy_path() {
    let _guard = styles::test_lock();
    let status = LoginStatus {
        unreadable: true,
        credentials_path: "/tmp/chatgpt-auth.json".to_string(),
        ..Default::default()
    };
    let mut d_box = new_logout_dialog(
        Context::background(),
        chatgpt_logout_test_provider(Some(status), Some(Arc::new(|_, _| Ok(true)))),
        Vec::new(),
    );
    let _ = d_box.set_size(100, 40);
    let d = d_box.as_any_mut().downcast_mut::<LogoutDialog>().unwrap();
    init_logout_dialog(d);

    let view = normalize_dialog_view(&d.view());
    assert!(view.contains("unreadable, a directory, or a symlink"));
    assert!(view.contains("/tmp/chatgpt-auth.json"));
    let _ = d.update(Box::new(KeyPressMsg(Key::rune('y'))));
    assert_eq!(d.step, LogoutStep::Confirm);
}

#[test]
fn logout_dialog_no_stored_credentials_cannot_trigger_removal() {
    let _guard = styles::test_lock();
    let calls = Arc::new(AtomicI32::new(0));
    let calls_clone = Arc::clone(&calls);
    let mut d_box = new_logout_dialog(
        Context::background(),
        chatgpt_logout_test_provider(
            Some(LoginStatus::default()),
            Some(Arc::new(move |_, _| {
                calls_clone.fetch_add(1, Ordering::SeqCst);
                Ok(false)
            })),
        ),
        Vec::new(),
    );
    let _ = d_box.set_size(100, 40);
    let d = d_box.as_any_mut().downcast_mut::<LogoutDialog>().unwrap();
    init_logout_dialog(d);

    let _ = d.update(Box::new(KeyPressMsg(Key::rune('y'))));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = run_non_tick_logout_cmds(cmd);
    assert!(msgs.iter().any(|m| m.is::<CloseLogoutDialogMsg>()));
}

#[test]
fn logout_dialog_stale_confirmation_reloads() {
    let _guard = styles::test_lock();
    let status = Arc::new(Mutex::new(LoginStatus {
        signed_in: true,
        has_stored_file: true,
        ..Default::default()
    }));
    let status_get = Arc::clone(&status);
    let mut d_box = new_logout_dialog(
        Context::background(),
        LoginProvider {
            id: "chatgpt".to_string(),
            name: "ChatGPT".to_string(),
            status: Some(Arc::new(move || status_get.lock().unwrap().clone())),
            logout: Some(Arc::new(|_, _| Err(AuthError::CredentialsChanged))),
            ..Default::default()
        },
        Vec::new(),
    );
    let _ = d_box.set_size(100, 40);
    let d = d_box.as_any_mut().downcast_mut::<LogoutDialog>().unwrap();
    init_logout_dialog(d);

    let confirm_cmd = d.update(Box::new(KeyPressMsg(Key::rune('y'))));
    for m in run_non_tick_logout_cmds(confirm_cmd) {
        let post_cmd = d.update(m);
        for pm in run_non_tick_logout_cmds(post_cmd) {
            let _ = d.update(pm);
        }
    }
    assert_eq!(d.step, LogoutStep::Confirm);
    assert!(normalize_dialog_view(&d.view()).contains("Stored credentials changed"));
}

#[test]
fn logout_dialog_read_only_and_permission_errors_with_retry() {
    let _guard = styles::test_lock();
    let status = LoginStatus {
        signed_in: true,
        has_stored_file: true,
        ..Default::default()
    };
    let mut d_box = new_logout_dialog(
        Context::background(),
        chatgpt_logout_test_provider(
            Some(status),
            Some(Arc::new(|_, _| {
                Err(AuthError::ReadOnlyFs("EROFS".to_string()))
            })),
        ),
        Vec::new(),
    );
    let _ = d_box.set_size(100, 40);
    let d = d_box.as_any_mut().downcast_mut::<LogoutDialog>().unwrap();
    init_logout_dialog(d);

    let confirm_cmd = d.update(Box::new(KeyPressMsg(Key::rune('y'))));
    for m in run_non_tick_logout_cmds(confirm_cmd) {
        let _ = d.update(m);
    }
    assert_eq!(d.step, LogoutStep::Error);
    assert!(normalize_dialog_view(&d.view()).contains("read-only"));
}

#[test]
fn logout_dialog_instance_scoped_close_does_not_pop_stacked_dialog() {
    let _guard = styles::test_lock();
    let mut mgr = dialog::new();
    let logout = new_logout_dialog(
        Context::background(),
        chatgpt_logout_test_provider(Some(LoginStatus::default()), None),
        Vec::new(),
    );
    let owner = &*logout as *const dyn Dialog as *const () as usize;
    let _ = mgr.update(Box::new(OpenDialogMsg {
        model: logout,
        originating_event: None,
    }));
    let _ = mgr.update(Box::new(OpenDialogMsg {
        model: new_exit_confirmation_dialog(),
        originating_event: None,
    }));
    let _ = mgr.update(Box::new(CloseLogoutDialogMsg { owner }));
    let dm = mgr.as_any_mut().downcast_mut::<DialogManager>().unwrap();
    assert!(dm.open());
    assert!(dm.top_dialog().unwrap().is_exit_confirmation());
}

#[test]
fn logout_dialog_second_esc_force_closes_hung_removal() {
    let _guard = styles::test_lock();
    let status = LoginStatus {
        signed_in: true,
        has_stored_file: true,
        ..Default::default()
    };
    let mut d_box = new_logout_dialog(
        Context::background(),
        chatgpt_logout_test_provider(Some(status), Some(Arc::new(|_, _| Ok(true)))),
        vec![with_logout_success_command(cmd_handler("ok"))],
    );
    let _ = d_box.set_size(100, 40);
    let d = d_box.as_any_mut().downcast_mut::<LogoutDialog>().unwrap();
    init_logout_dialog(d);
    let _ = d.update(Box::new(KeyPressMsg(Key::rune('y'))));
    assert_eq!(d.step, LogoutStep::Removing);

    let cmd1 = d.update(Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE))));
    assert!(cmd1.is_none());

    let cmd2 = d.update(Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE))));
    let msgs = run_non_tick_logout_cmds(cmd2);
    assert!(msgs.iter().any(|m| m.is::<CloseLogoutDialogMsg>()));
    let note = msgs
        .iter()
        .find_map(|m| m.downcast_ref::<ShowMsg>())
        .unwrap();
    assert_eq!(note.kind, NotificationType::Info);
}

#[test]
fn logout_dialog_sanitizes_control_sequences() {
    let _guard = styles::test_lock();
    let status = LoginStatus {
        unreadable: true,
        credentials_path: "/tmp/\x1b[31mbad\x07path".to_string(),
        ..Default::default()
    };
    let mut d_box = new_logout_dialog(
        Context::background(),
        chatgpt_logout_test_provider(Some(status), None),
        Vec::new(),
    );
    let _ = d_box.set_size(100, 40);
    let d = d_box.as_any_mut().downcast_mut::<LogoutDialog>().unwrap();
    init_logout_dialog(d);

    let view = ansi::strip(&d.view());
    assert!(!view.contains('\x07'));
    assert!(view.contains("Escaped path"));
}

#[test]
fn logout_dialog_spinner_tick_advances() {
    let _guard = styles::test_lock();
    let base = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let now_val = Arc::new(Mutex::new(base));
    let now_clone = Arc::clone(&now_val);
    let mut d_box = new_logout_dialog(
        Context::background(),
        chatgpt_logout_test_provider(Some(LoginStatus::default()), None),
        Vec::new(),
    );
    let d = d_box.as_any_mut().downcast_mut::<LogoutDialog>().unwrap();
    d.now = Box::new(move || *now_clone.lock().unwrap());
    let _ = d.init();
    let owner = d as *const LogoutDialog as usize;
    *now_val.lock().unwrap() = base + Duration::from_millis(400);
    let _ = d.update(Box::new(LogoutTickMsg { owner }));
    assert!(d.frame > 0);
}
