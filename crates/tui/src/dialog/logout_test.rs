//! Port of `docker-agent/pkg/tui/dialog/logout_test.go`.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use ruagent_core::context::Context;

use crate::ansi;
use crate::clipboard;
use crate::components::notification::{ShowMsg, Type as NotificationType};
use crate::core::cmd_handler;
use crate::core::layout::Model;
use crate::dialog;
use crate::dialog::common::dialog::{Dialog, OpenDialogMsg};
use crate::dialog::dialog::{CloseLogoutDialogMsg, DialogManager, Manager};
use crate::dialog::exit_confirmation::new_exit_confirmation_dialog;
use crate::dialog::internal::testutil::collect_msgs;
use crate::dialog::login::{
    set_auth_discard_command, AuthError, LoginProvider, LoginStatus, LogoutFn,
};
use crate::dialog::login_test::{chatgpt_test_provider, normalize_dialog_view};
use crate::dialog::logout::{
    is_logout_dialog, new_logout_dialog, with_logout_success_command, LogoutCompletedMsg,
    LogoutDialog, LogoutDialogOption, LogoutStep, LogoutTickMsg,
};
use crate::lipgloss;
use crate::styles;
use crate::tea::{
    Cmd, Key, KeyCode, KeyMod, KeyPressMsg, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg,
    MouseReleaseMsg, Msg, SetClipboardMsg, WindowSizeMsg, KEY_ENTER, KEY_ESCAPE,
};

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

fn shared_logout_provider(
    status: &Arc<Mutex<LoginStatus>>,
    logout: Option<LogoutFn>,
) -> LoginProvider {
    let st = Arc::clone(status);
    let mut p = chatgpt_logout_test_provider(None, logout);
    p.status = Some(Arc::new(move || st.lock().unwrap().clone()));
    p
}

fn key(code: KeyCode) -> Msg {
    Box::new(KeyPressMsg(Key::new(code, KeyMod::NONE)))
}

fn rune(c: char) -> Msg {
    Box::new(KeyPressMsg(Key::rune(c)))
}

fn new_test_logout(provider: LoginProvider, opts: Vec<LogoutDialogOption>) -> Box<dyn Dialog> {
    let mut d = new_logout_dialog(Context::background(), provider, opts);
    let _ = d.set_size(100, 40);
    d
}

fn as_logout(d: &mut Box<dyn Dialog>) -> &mut LogoutDialog {
    d.as_any_mut().downcast_mut::<LogoutDialog>().unwrap()
}

/// Runs `cmd`, feeds each result to `d`, then runs and feeds any follow-up.
fn drive_two_levels(d: &mut LogoutDialog, cmd: Cmd) {
    for m in run_non_tick_logout_cmds(cmd) {
        let post = d.update(m);
        for pm in run_non_tick_logout_cmds(post) {
            let _ = d.update(pm);
        }
    }
}

fn notification_text(msgs: &[Msg]) -> String {
    msgs.iter()
        .filter_map(|m| m.downcast_ref::<ShowMsg>())
        .map(|n| n.text.clone())
        .next_back()
        .unwrap_or_default()
}

fn has_str_msg(msgs: &[Msg], want: &str) -> bool {
    msgs.iter().any(|m| m.downcast_ref::<&str>() == Some(&want))
}

#[test]
fn logout_dialog_async_status_load_does_not_block_constructor() {
    let _guard = styles::test_lock();
    let status_calls = Arc::new(AtomicI32::new(0));
    let logout_calls = Arc::new(AtomicI32::new(0));
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let started_tx = Mutex::new(Some(started_tx));
    let release_rx = Mutex::new(release_rx);

    let sc = Arc::clone(&status_calls);
    let lc = Arc::clone(&logout_calls);
    let p = LoginProvider {
        id: "chatgpt".to_string(),
        name: "ChatGPT".to_string(),
        status: Some(Arc::new(move || {
            sc.fetch_add(1, Ordering::SeqCst);
            drop(started_tx.lock().unwrap().take());
            let _ = release_rx.lock().unwrap().recv();
            LoginStatus {
                signed_in: true,
                has_stored_file: true,
                ..Default::default()
            }
        })),
        logout: Some(Arc::new(move |_, _| {
            lc.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        })),
        ..Default::default()
    };

    // Constructor must not invoke Status synchronously on the UI thread.
    let mut d_box = new_test_logout(p, Vec::new());
    let d = as_logout(&mut d_box);
    assert_eq!(status_calls.load(Ordering::SeqCst), 0);
    assert!(d.status_loading);
    assert!(normalize_dialog_view(&d.view()).contains("Checking local ChatGPT credentials"));

    // y while status is loading must not trigger Logout.
    assert!(d.update(rune('y')).is_none());
    assert_eq!(logout_calls.load(Ordering::SeqCst), 0);

    let init_cmd = d.init();
    assert!(!init_cmd.is_none());
    let done = std::thread::spawn(move || run_non_tick_logout_cmds(init_cmd).len());

    // Dropping the sender signals that Status has been entered.
    let _ = started_rx.recv();

    // Esc while status is loading closes cleanly without blocking.
    let msgs = run_non_tick_logout_cmds(d.update(key(KEY_ESCAPE)));
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].is::<CloseLogoutDialogMsg>());

    release_tx.send(()).unwrap();
    let _ = done.join().unwrap();
}

#[test]
fn logout_dialog_copies_unreadable_path_without_display_wrapping() {
    let _guard = styles::test_lock();
    let _clip_guard = clipboard::test_lock();
    let copied = Arc::new(Mutex::new(String::new()));
    let c = Arc::clone(&copied);
    let _restore = clipboard::set_writer_for_test(move |s| {
        *c.lock().unwrap() = s.to_string();
        Ok(())
    });
    let path = format!("/tmp/my config/{}/chatgpt-auth.json", "資料".repeat(18));
    let status = LoginStatus {
        unreadable: true,
        credentials_path: path.clone(),
        ..Default::default()
    };
    let mut d_box = new_logout_dialog(
        Context::background(),
        chatgpt_logout_test_provider(Some(status), None),
        Vec::new(),
    );
    let _ = d_box.set_size(60, 30);
    let d = as_logout(&mut d_box);
    init_logout_dialog(d);

    let view = ansi::strip(&d.view());
    assert!(view.contains("copy path"));
    assert!(view.contains("/tmp/my config/"));
    assert_eq!(path.matches('資').count(), view.matches('資').count());
    assert_eq!(path.matches('料').count(), view.matches('料').count());
    let cmd = d.update(rune('c'));
    assert!(!cmd.is_none());
    let msgs = collect_msgs(cmd);
    assert!(msgs
        .iter()
        .any(|m| m.downcast_ref::<SetClipboardMsg>() == Some(&SetClipboardMsg(path.clone()))));
    assert_eq!(*copied.lock().unwrap(), path);
    assert!(!d.closed);
    d.close();
}

#[test]
fn logout_dialog_unreadable_entry_short_circuits_to_manual_hint() {
    let _guard = styles::test_lock();
    let calls = Arc::new(AtomicI32::new(0));
    let cc = Arc::clone(&calls);
    let status = LoginStatus {
        has_stored_file: true,
        unreadable: true,
        credentials_path: "/tmp/cagent/chatgpt-auth.json".to_string(),
        ..Default::default()
    };
    let mut d_box = new_test_logout(
        chatgpt_logout_test_provider(
            Some(status),
            Some(Arc::new(move |_, _| {
                cc.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            })),
        ),
        Vec::new(),
    );
    let d = as_logout(&mut d_box);
    init_logout_dialog(d);

    let view = normalize_dialog_view(&d.view());
    assert!(view.contains("unreadable, a directory, or a symlink"));
    assert!(view.contains("will not remove an entry whose contents cannot be read and verified"));
    assert!(view.contains("/tmp/cagent/chatgpt-auth.json"));
    assert!(!view.contains("Remove local ChatGPT credentials?"));

    // y is ignored; never prompts or attempts removal.
    assert!(d.update(rune('y')).is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // Enter closes the informational view.
    let msgs = run_non_tick_logout_cmds(d.update(key(KEY_ENTER)));
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].is::<CloseLogoutDialogMsg>());
}

#[test]
fn logout_dialog_corrupt_and_incomplete_files_allow_removal() {
    let _guard = styles::test_lock();
    let cases = [
        (
            "corrupt credentials file",
            LoginStatus {
                corrupt: true,
                has_stored_file: true,
                ..Default::default()
            },
            "Remove corrupt local ChatGPT credentials file?",
        ),
        (
            "incomplete file with empty access token",
            LoginStatus {
                has_stored_file: true,
                ..Default::default()
            },
            "Incomplete local credentials file found",
        ),
    ];
    for (name, initial, contains) in cases {
        let status = Arc::new(Mutex::new(initial));
        let removed = Arc::new(AtomicBool::new(false));
        let (st, rm) = (Arc::clone(&status), Arc::clone(&removed));
        let mut d_box = new_test_logout(
            shared_logout_provider(
                &status,
                Some(Arc::new(move |_, _| {
                    rm.store(true, Ordering::SeqCst);
                    let mut g = st.lock().unwrap();
                    g.corrupt = false;
                    g.has_stored_file = false;
                    Ok(true)
                })),
            ),
            Vec::new(),
        );
        let d = as_logout(&mut d_box);
        init_logout_dialog(d);

        assert!(
            normalize_dialog_view(&d.view()).contains(contains),
            "{name}"
        );

        let cmd = d.update(rune('y'));
        assert!(!cmd.is_none(), "{name}");
        drive_two_levels(d, cmd);
        assert!(removed.load(Ordering::SeqCst), "{name}");
        assert_eq!(d.step, LogoutStep::Success, "{name}");
        assert!(
            normalize_dialog_view(&d.view()).contains("Signed out of ChatGPT locally"),
            "{name}"
        );
    }
}

#[test]
fn logout_dialog_async_non_blocking_and_cancellation_while_blocked() {
    let _guard = styles::test_lock();
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let started_tx = Mutex::new(Some(started_tx));
    let status = LoginStatus {
        signed_in: true,
        has_stored_file: true,
        account_label: "alice@example.com".to_string(),
        ..Default::default()
    };
    let mut d_box = new_test_logout(
        chatgpt_logout_test_provider(
            Some(status),
            Some(Arc::new(move |ctx, _| {
                drop(started_tx.lock().unwrap().take());
                while !ctx.is_cancelled() {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(AuthError::Canceled)
            })),
        ),
        Vec::new(),
    );
    let d = as_logout(&mut d_box);
    init_logout_dialog(d);

    let cmd = d.update(rune('y'));
    assert!(!cmd.is_none());
    assert_eq!(d.step, LogoutStep::Removing);
    assert!(normalize_dialog_view(&d.view()).contains("Removing local ChatGPT credentials"));

    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done_tx.send(run_non_tick_logout_cmds(cmd));
    });

    let _ = started_rx.recv();

    // First Esc cancels the context and transitions to the cancelling state.
    assert!(d.update(key(KEY_ESCAPE)).is_none());
    assert!(d.cancelling);
    assert!(normalize_dialog_view(&d.view()).contains("Cancelling sign-out"));

    let mut msgs = done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("logout command did not cancel promptly");
    assert_eq!(msgs.len(), 1);
    let final_msgs = collect_msgs(d.update(msgs.remove(0)));
    assert!(final_msgs.iter().any(|m| m.is::<CloseLogoutDialogMsg>()));
    let notif = notification_text(&final_msgs);
    assert!(notif.contains("sign-out cancelled"));
    assert!(notif.contains("not removed"));
}

#[test]
fn logout_dialog_cancel_racing_with_already_completed_removal_reports_honestly() {
    let _guard = styles::test_lock();
    let status = LoginStatus {
        signed_in: true,
        has_stored_file: true,
        ..Default::default()
    };
    let mut d_box = new_test_logout(
        chatgpt_logout_test_provider(Some(status), Some(Arc::new(|_, _| Ok(true)))),
        Vec::new(),
    );
    let d = as_logout(&mut d_box);
    init_logout_dialog(d);

    let cmd = d.update(rune('y'));
    assert!(!cmd.is_none());
    let seq = d.logout_seq;

    // Esc lands right as removal already succeeded.
    let _ = d.update(key(KEY_ESCAPE));
    assert!(d.cancelling);

    let owner = d as *const LogoutDialog as usize;
    let final_msgs = collect_msgs(d.update(Box::new(LogoutCompletedMsg {
        owner,
        seq,
        removed: true,
        err: None,
    })));
    let notif = notification_text(&final_msgs);
    assert!(notif.contains("completed before cancellation"));
    assert!(notif.contains("local credentials were removed"));
}

#[test]
fn logout_dialog_rechecks_before_resuming_startup() {
    let _guard = styles::test_lock();
    for step in [LogoutStep::Confirm, LogoutStep::Success] {
        for code in [KEY_ENTER, KEY_ESCAPE] {
            let name = format!("step={step:?}/key={code:?}");
            let status = Arc::new(Mutex::new(LoginStatus::default()));
            let calls = Arc::new(AtomicI32::new(0));
            let cc = Arc::clone(&calls);
            let mut d_box = new_test_logout(
                shared_logout_provider(
                    &status,
                    Some(Arc::new(move |_, _| {
                        cc.fetch_add(1, Ordering::SeqCst);
                        Ok(false)
                    })),
                ),
                vec![with_logout_success_command(cmd_handler("sent"))],
            );
            let d = as_logout(&mut d_box);
            d.step = step;
            init_logout_dialog(d);

            *status.lock().unwrap() = LoginStatus {
                signed_in: true,
                account_label: "replacement".to_string(),
                fingerprint: Some(Arc::new("new")),
                ..Default::default()
            };
            let check = d.update(key(code));
            assert!(d.status_loading, "{name}");
            let mut msgs = run_non_tick_logout_cmds(check);
            assert_eq!(msgs.len(), 1, "{name}");
            assert!(d.update(msgs.remove(0)).is_none(), "{name}");
            assert!(!d.closed, "{name}");
            assert_eq!(d.step, LogoutStep::Confirm, "{name}");
            let fp = d.status.fingerprint.as_ref().unwrap();
            assert_eq!(fp.downcast_ref::<&str>(), Some(&"new"), "{name}");
            assert!(
                normalize_dialog_view(&d.view()).contains("replacement"),
                "{name}"
            );
            assert_eq!(
                calls.load(Ordering::SeqCst),
                0,
                "{name}: a replacement login needs fresh confirmation"
            );
        }
    }
}

#[test]
fn logout_dialog_waits_for_status_before_accepting_enter() {
    let _guard = styles::test_lock();
    let mut d_box = new_test_logout(
        chatgpt_logout_test_provider(Some(LoginStatus::default()), None),
        vec![with_logout_success_command(cmd_handler("sent"))],
    );
    set_auth_discard_command(&mut *d_box, cmd_handler("skipped"));
    let d = as_logout(&mut d_box);
    d.step = LogoutStep::Success;
    let load = d.init();
    assert!(!normalize_dialog_view(&d.view()).contains("Enter"));
    assert!(d.update(key(KEY_ENTER)).is_none());
    assert!(!d.closed);
    for m in run_non_tick_logout_cmds(load) {
        let _ = d.update(m);
    }
    let verify = d.update(key(KEY_ENTER));
    assert!(d.status_loading);
    let cancel = d.update(key(KEY_ESCAPE));
    assert!(has_str_msg(&collect_msgs(cancel), "skipped"));
    for m in run_non_tick_logout_cmds(verify) {
        assert!(d.update(m).is_none());
    }
}

#[test]
fn logout_dialog_cancellation_discards_pending_startup_prompts() {
    let _guard = styles::test_lock();
    let cases: [(&str, bool, Option<AuthError>, bool); 5] = [
        ("cancelled", false, Some(AuthError::Canceled), false),
        ("already removed", true, None, false),
        ("already absent", false, None, false),
        (
            "failed",
            false,
            Some(AuthError::Other("unlink failed".to_string())),
            false,
        ),
        ("force close", false, None, true),
    ];
    for (name, removed, err, force) in cases {
        let status = LoginStatus {
            signed_in: true,
            has_stored_file: true,
            ..Default::default()
        };
        let logout: LogoutFn = Arc::new(move |_, _| match &err {
            Some(e) => Err(e.clone()),
            None => Ok(removed),
        });
        let mut d_box = new_test_logout(
            chatgpt_logout_test_provider(Some(status), Some(logout)),
            vec![with_logout_success_command(cmd_handler("sent"))],
        );
        set_auth_discard_command(&mut *d_box, cmd_handler("skipped"));
        let d = as_logout(&mut d_box);
        init_logout_dialog(d);
        let start = d.update(rune('y'));
        let _ = d.update(key(KEY_ESCAPE));
        let cmd = if force {
            d.update(key(KEY_ESCAPE))
        } else {
            let mut msgs = run_non_tick_logout_cmds(start);
            assert_eq!(msgs.len(), 1, "{name}");
            d.update(msgs.remove(0))
        };
        let msgs = collect_msgs(cmd);
        assert!(has_str_msg(&msgs, "skipped"), "{name}");
        assert!(!has_str_msg(&msgs, "sent"), "{name}");
    }
}

#[test]
fn logout_dialog_cross_process_races_reported_honestly() {
    let _guard = styles::test_lock();

    // Unreadable replacement after interactive sign-out.
    {
        let status = Arc::new(Mutex::new(LoginStatus {
            signed_in: true,
            has_stored_file: true,
            ..Default::default()
        }));
        let st = Arc::clone(&status);
        let mut d_box = new_test_logout(
            shared_logout_provider(
                &status,
                Some(Arc::new(move |_, _| {
                    *st.lock().unwrap() = LoginStatus {
                        has_stored_file: true,
                        unreadable: true,
                        credentials_path: "/tmp/chatgpt-auth.json".to_string(),
                        ..Default::default()
                    };
                    Ok(true)
                })),
            ),
            Vec::new(),
        );
        let d = as_logout(&mut d_box);
        init_logout_dialog(d);

        let remove = d.update(rune('y'));
        for m in run_non_tick_logout_cmds(remove) {
            let reload = d.update(m);
            assert!(!normalize_dialog_view(&d.view()).contains("Signed out"));
            for loaded in run_non_tick_logout_cmds(reload) {
                let _ = d.update(loaded);
            }
        }
        let view = normalize_dialog_view(&d.view());
        assert!(view.contains("Inspect and remove it manually"));
        assert!(view.contains("/tmp/chatgpt-auth.json"));
        assert!(!view.contains("Signed out"));
        assert!(d.update(rune('y')).is_none());
    }

    // Credentials already removed by another process.
    {
        let status = Arc::new(Mutex::new(LoginStatus {
            signed_in: true,
            has_stored_file: true,
            ..Default::default()
        }));
        let st = Arc::clone(&status);
        let mut d_box = new_test_logout(
            shared_logout_provider(
                &status,
                Some(Arc::new(move |_, _| {
                    let mut g = st.lock().unwrap();
                    g.signed_in = false;
                    g.has_stored_file = false;
                    Ok(false)
                })),
            ),
            Vec::new(),
        );
        let d = as_logout(&mut d_box);
        init_logout_dialog(d);

        let cmd = d.update(rune('y'));
        drive_two_levels(d, cmd);
        assert_eq!(d.step, LogoutStep::Success);
        let view = normalize_dialog_view(&d.view());
        assert!(view.contains("No stored ChatGPT credentials were found"));
        assert!(view.contains("already absent"));
    }

    for removed in [false, true] {
        let status = LoginStatus {
            signed_in: true,
            has_stored_file: true,
            ..Default::default()
        };
        let mut d_box = new_test_logout(
            chatgpt_logout_test_provider(Some(status), Some(Arc::new(move |_, _| Ok(removed)))),
            Vec::new(),
        );
        let d = as_logout(&mut d_box);
        init_logout_dialog(d);

        let cmd = d.update(rune('y'));
        drive_two_levels(d, cmd);
        assert_eq!(d.step, LogoutStep::Success, "removed={removed}");
        let view = normalize_dialog_view(&d.view());
        assert!(
            view.contains("New local credentials are active"),
            "removed={removed}"
        );
        assert!(!view.contains("Signed out"), "removed={removed}");
    }
}

fn mouse(x: i32, y: i32) -> Mouse {
    Mouse {
        x,
        y,
        button: MouseButton::Left,
        modifiers: KeyMod::NONE,
    }
}

fn drag(mgr: &mut Box<dyn Manager>, x: i32, from_y: i32, to_y: i32) {
    let _ = mgr.update(Box::new(MouseClickMsg(mouse(x, from_y))));
    let _ = mgr.update(Box::new(MouseMotionMsg(mouse(x, to_y))));
    let _ = mgr.update(Box::new(MouseReleaseMsg(mouse(x, to_y))));
}

#[test]
fn logout_dialog_pinned_while_confirming_cannot_be_dragged_off_screen() {
    let _guard = styles::test_lock();
    let mut mgr = dialog::new();
    let _ = mgr.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 40,
    }));
    let status = LoginStatus {
        signed_in: true,
        has_stored_file: true,
        account_label: "alice@example.com (plus)".to_string(),
        active_model_uses_provider: true,
        ..Default::default()
    };
    let d = new_logout_dialog(
        Context::background(),
        chatgpt_logout_test_provider(Some(status), Some(Arc::new(|_, _| Ok(true)))),
        Vec::new(),
    );

    // Open and drag while still loading, then deliver the loaded status.
    let open_cmd = mgr.update(Box::new(OpenDialogMsg {
        model: d,
        originating_event: None,
    }));
    let (start_row, start_col) = mgr.top_dialog().unwrap().position();
    drag(&mut mgr, start_col + 5, start_row + 1, start_row + 25);

    for m in run_non_tick_logout_cmds(open_cmd) {
        let _ = mgr.update(m);
    }
    assert!(mgr.top_dialog().unwrap().fixed_position());

    // A further downward title drag must leave the layer pinned at its
    // centered position with the full footer visible.
    let (centered_row, centered_col) = mgr.top_dialog().unwrap().position();
    drag(
        &mut mgr,
        centered_col + 5,
        centered_row + 1,
        centered_row + 25,
    );

    let layers = mgr.get_layers();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].x, centered_col);
    assert_eq!(layers[0].y, centered_row);
    let view = mgr.top_dialog().unwrap().view();
    assert!(layers[0].y + lipgloss::height(&view) as i32 <= 40);
    assert!(normalize_dialog_view(&view).contains("Remove local ChatGPT credentials?"));
}

#[test]
fn logout_dialog_requires_horizontal_room_and_remains_pinned() {
    let _guard = styles::test_lock();
    let calls = Arc::new(AtomicI32::new(0));
    let cc = Arc::clone(&calls);
    let status = LoginStatus {
        signed_in: true,
        has_stored_file: true,
        ..Default::default()
    };
    let mut d_box = new_logout_dialog(
        Context::background(),
        chatgpt_logout_test_provider(
            Some(status),
            Some(Arc::new(move |_, _| {
                cc.fetch_add(1, Ordering::SeqCst);
                Ok(false)
            })),
        ),
        Vec::new(),
    );
    let _ = d_box.set_size(18, 30);
    let d = as_logout(&mut d_box);
    assert!(d.fixed_position(), "status loading is pinned");
    init_logout_dialog(d);
    assert!(d.update(rune('y')).is_none());
    assert_eq!(d.step, LogoutStep::Confirm);
    assert!(normalize_dialog_view(&d.view()).contains("Resize to confirm"));
    for step in [LogoutStep::Removing, LogoutStep::Success, LogoutStep::Error] {
        d.step = step;
        assert!(d.fixed_position());
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "confirmation must not remove credentials in a narrow terminal"
    );
}
