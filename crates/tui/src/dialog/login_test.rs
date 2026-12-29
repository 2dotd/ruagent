//! Port of `docker-agent/pkg/tui/dialog/login_test.go`.

use std::net::TcpListener;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use ruagent_core::context::Context;

use crate::ansi;
use crate::components::notification::{ShowMsg, Type as NotificationType};
use crate::core::cmd_handler;
use crate::core::layout::{Model, Sizeable};
use crate::dialog;
use crate::dialog::common::dialog::{CloseAllDialogsMsg, Dialog, OpenDialogMsg};
use crate::dialog::dialog::{CloseLoginDialogMsg, DialogManager, Manager};
use crate::dialog::exit_confirmation::new_exit_confirmation_dialog;
use crate::dialog::internal::testutil::collect_msgs;
use crate::dialog::login::{
    is_auth_dialog, is_login_dialog, new_login_dialog, with_login_clipboard_writer,
    with_login_success_command, AuthError, LoginBrowserOpenedMsg, LoginDialog, LoginFlow,
    LoginOutcome, LoginProvider, LoginStatus, LoginStep, LoginTickMsg, StartFn,
};
use crate::lipgloss;
use crate::styles;
use crate::tea::{
    Cmd, Key, KeyMod, KeyPressMsg, Msg, WindowSizeMsg, KEY_DOWN, KEY_END, KEY_ENTER, KEY_ESCAPE,
    KEY_HOME, KEY_PGDOWN, KEY_UP,
};

struct FakeLoginFlow {
    auth_url: String,
    browser_err: Option<AuthError>,
    browser_calls: AtomicI32,
    close_calls: AtomicI32,
    cancel_calls: AtomicI32,
    wait_tx: Mutex<Option<mpsc::Sender<Result<LoginOutcome, AuthError>>>>,
    wait_rx: Mutex<mpsc::Receiver<Result<LoginOutcome, AuthError>>>,
    state: Mutex<(Option<LoginOutcome>, Option<AuthError>)>,
}

impl FakeLoginFlow {
    fn new(auth_url: &str) -> Arc<Self> {
        let (tx, rx) = mpsc::channel();
        Arc::new(Self {
            auth_url: auth_url.to_string(),
            browser_err: None,
            browser_calls: AtomicI32::new(0),
            close_calls: AtomicI32::new(0),
            cancel_calls: AtomicI32::new(0),
            wait_tx: Mutex::new(Some(tx)),
            wait_rx: Mutex::new(rx),
            state: Mutex::new((None, None)),
        })
    }

    fn send_result(&self, res: Result<LoginOutcome, AuthError>) {
        if let Some(tx) = self.wait_tx.lock().unwrap().take() {
            let _ = tx.send(res);
        }
    }
}

impl LoginFlow for FakeLoginFlow {
    fn auth_url(&self) -> String {
        self.auth_url.clone()
    }

    fn open_browser(&self, _ctx: &Context) -> Result<(), AuthError> {
        self.browser_calls.fetch_add(1, Ordering::SeqCst);
        match &self.browser_err {
            Some(e) => Err(e.clone()),
            None => Ok(()),
        }
    }

    fn wait(&self, ctx: &Context) -> Result<LoginOutcome, AuthError> {
        loop {
            if ctx.is_cancelled() {
                return Err(AuthError::Canceled);
            }
            let rx = self.wait_rx.lock().unwrap();
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok(res) => return res,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(AuthError::Canceled),
            }
        }
    }

    fn cancel(&self) -> Result<LoginOutcome, AuthError> {
        self.cancel_calls.fetch_add(1, Ordering::SeqCst);
        self.close_calls.fetch_add(1, Ordering::SeqCst);
        let g = self.state.lock().unwrap();
        if let Some(ref o) = g.0 {
            return Ok(o.clone());
        }
        if let Some(ref e) = g.1 {
            return Err(e.clone());
        }
        Err(AuthError::Canceled)
    }

    fn close(&self) -> Result<(), AuthError> {
        self.close_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

pub(super) fn chatgpt_test_provider(
    status: Option<LoginStatus>,
    start: Option<StartFn>,
) -> LoginProvider {
    let st = status.unwrap_or_default();
    LoginProvider {
        id: "chatgpt".to_string(),
        name: "ChatGPT".to_string(),
        callback_note: "Callback listens on http://localhost:1455/auth/callback on this host."
            .to_string(),
        effect_note:
            "Credentials are saved locally and take effect on the next ChatGPT model request."
                .to_string(),
        status: Some(Arc::new(move || st.clone())),
        start,
        logout: None,
    }
}

fn run_non_tick_cmds(cmd: Cmd) -> Vec<Msg> {
    collect_msgs(cmd)
        .into_iter()
        .filter(|m| !m.is::<LoginTickMsg>())
        .collect()
}

pub(super) fn normalize_dialog_view(view: &str) -> String {
    ansi::strip(view)
        .replace('│', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn start_dialog_to_authorizing(d: &mut LoginDialog) -> Cmd {
    let init_cmd = d.init();
    assert!(!init_cmd.is_none());
    let mut msgs = run_non_tick_cmds(init_cmd);
    assert_eq!(msgs.len(), 1);
    let wait_cmd = d.update(msgs.remove(0));
    assert_eq!(d.step, LoginStep::Authorizing);
    wait_cmd
}

#[test]
fn login_dialog_starts_immediately_and_supports_browser_copy_and_completion() {
    let _guard = styles::test_lock();
    const AUTH_URL: &str =
        "https://auth.openai.com/oauth/authorize?client_id=test&state=secretstate1234567890";
    let mut flow = FakeLoginFlow::new(AUTH_URL);
    Arc::get_mut(&mut flow).unwrap().browser_err =
        Some(AuthError::Other("no display available".to_string()));
    let flow_for_start = Arc::clone(&flow);

    let copied = Arc::new(Mutex::new(String::new()));
    let copied_clone = Arc::clone(&copied);

    let status = LoginStatus {
        signed_in: true,
        account_label: "alice@example.com (plus)".to_string(),
        env_override_active: true,
        ..Default::default()
    };

    let mut d_box = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(
            Some(status),
            Some(Arc::new(move |_| {
                Ok(Arc::clone(&flow_for_start) as Arc<dyn LoginFlow>)
            })),
        ),
        vec![with_login_clipboard_writer(move |text| {
            *copied_clone.lock().unwrap() = text.to_string();
            Ok(())
        })],
    );
    assert!(is_login_dialog(&mut *d_box));
    assert!(is_auth_dialog(&mut *d_box));
    let _ = d_box.update(Box::new(WindowSizeMsg {
        width: 120,
        height: 40,
    }));

    let d = d_box.as_any_mut().downcast_mut::<LoginDialog>().unwrap();
    assert_eq!(d.step, LoginStep::Starting);
    let wait_cmd = start_dialog_to_authorizing(d);
    assert_eq!(flow.browser_calls.load(Ordering::SeqCst), 0);

    let raw = d.view();
    let view_no_newlines = ansi::strip(&raw).replace('\n', "");
    let view = normalize_dialog_view(&raw);
    assert!(view.contains("Sign In — ChatGPT"));
    assert!(view_no_newlines.contains("secretstate1234567890"));
    assert!(view.contains("CHATGPT_OAUTH_TOKEN"));

    // Press o to launch browser.
    let cmd = d.update(Box::new(KeyPressMsg(Key::rune('o'))));
    for m in run_non_tick_cmds(cmd) {
        let _ = d.update(m);
    }
    assert_eq!(flow.browser_calls.load(Ordering::SeqCst), 1);
    assert!(normalize_dialog_view(&d.view()).contains("Could not launch browser"));

    // Press c to copy URL.
    let cmd = d.update(Box::new(KeyPressMsg(Key::rune('c'))));
    for m in run_non_tick_cmds(cmd) {
        let _ = d.update(m);
    }
    assert_eq!(*copied.lock().unwrap(), AUTH_URL);
    assert!(normalize_dialog_view(&d.view()).contains("Authorization URL copied to clipboard."));

    // Complete login.
    flow.send_result(Ok(LoginOutcome {
        account_label: "bob@example.com".to_string(),
    }));
    for m in run_non_tick_cmds(wait_cmd) {
        let _ = d.update(m);
    }
    assert_eq!(d.step, LoginStep::Success);
    assert!(normalize_dialog_view(&d.view()).contains("Signed in as bob@example.com"));
}

#[test]
fn login_dialog_bounded_height_and_scrolling_at_small_terminals() {
    let _guard = styles::test_lock();
    let flow = FakeLoginFlow::new("https://auth.openai.com/oauth/authorize?state=longstate");
    let flow_for_start = Arc::clone(&flow);
    let mut d_box = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(
            None,
            Some(Arc::new(move |_| {
                Ok(Arc::clone(&flow_for_start) as Arc<dyn LoginFlow>)
            })),
        ),
        Vec::new(),
    );
    let d = d_box.as_any_mut().downcast_mut::<LoginDialog>().unwrap();
    let _ = start_dialog_to_authorizing(d);

    for (w, h) in [(60, 14), (80, 18), (100, 30)] {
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
fn login_dialog_plain_copy_view_by_key_and_copy_failure_and_fixed_drag() {
    let _guard = styles::test_lock();
    let flow = FakeLoginFlow::new("https://auth.openai.com/oauth/authorize?state=plain");
    let flow_for_start = Arc::clone(&flow);
    let mut d_box = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(
            None,
            Some(Arc::new(move |_| {
                Ok(Arc::clone(&flow_for_start) as Arc<dyn LoginFlow>)
            })),
        ),
        vec![with_login_clipboard_writer(|_| Err("no xclip".to_string()))],
    );
    let _ = d_box.update(Box::new(WindowSizeMsg {
        width: 80,
        height: 24,
    }));
    {
        let d = d_box.as_any_mut().downcast_mut::<LoginDialog>().unwrap();
        let _ = start_dialog_to_authorizing(d);
    }

    assert!(!d_box.fixed_position());
    assert!(!d_box.uses_native_text_selection());

    let _ = d_box.update(Box::new(KeyPressMsg(Key::rune('p'))));
    assert!(d_box.fixed_position());
    assert!(d_box.uses_native_text_selection());
    assert_eq!(d_box.position().1, 0);

    let _ = d_box.update(Box::new(KeyPressMsg(Key::rune('p'))));
    assert!(!d_box.fixed_position());

    // Copy failure switches to plain copy automatically.
    let cmd = d_box.update(Box::new(KeyPressMsg(Key::rune('c'))));
    for m in run_non_tick_cmds(cmd) {
        let _ = d_box.update(m);
    }
    assert!(d_box.fixed_position());
    assert!(d_box.view().contains("Copy failed"));
}

#[test]
fn login_dialog_plain_copy_bounds_short_terminal() {
    let _guard = styles::test_lock();
    let long_url = format!("https://example.com/{}", "a".repeat(500));
    let flow = FakeLoginFlow::new(&long_url);
    let flow_for_start = Arc::clone(&flow);
    let mut d_box = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(
            None,
            Some(Arc::new(move |_| {
                Ok(Arc::clone(&flow_for_start) as Arc<dyn LoginFlow>)
            })),
        ),
        Vec::new(),
    );
    let _ = d_box.update(Box::new(WindowSizeMsg {
        width: 40,
        height: 6,
    }));
    {
        let d = d_box.as_any_mut().downcast_mut::<LoginDialog>().unwrap();
        let _ = start_dialog_to_authorizing(d);
    }
    let _ = d_box.update(Box::new(KeyPressMsg(Key::rune('p'))));
    assert!(lipgloss::height(&d_box.view()) <= 6);

    for code in [KEY_DOWN, KEY_PGDOWN, KEY_END, KEY_HOME, KEY_UP] {
        let _ = d_box.update(Box::new(KeyPressMsg(Key::new(code, KeyMod::NONE))));
        assert!(lipgloss::height(&d_box.view()) <= 6);
    }
}

#[test]
fn login_dialog_cancel_closes_flow_and_preserves_credentials_notice() {
    let _guard = styles::test_lock();
    let flow = FakeLoginFlow::new("https://example.com/auth");
    let flow_for_start = Arc::clone(&flow);
    let status = LoginStatus {
        signed_in: true,
        ..Default::default()
    };
    let mut d_box = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(
            Some(status),
            Some(Arc::new(move |_| {
                Ok(Arc::clone(&flow_for_start) as Arc<dyn LoginFlow>)
            })),
        ),
        Vec::new(),
    );
    let d = d_box.as_any_mut().downcast_mut::<LoginDialog>().unwrap();
    let _ = start_dialog_to_authorizing(d);

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE))));
    let msgs = run_non_tick_cmds(cmd);
    assert!(msgs.iter().any(|m| m.is::<CloseLoginDialogMsg>()));
    let note = msgs
        .iter()
        .find_map(|m| m.downcast_ref::<ShowMsg>())
        .unwrap();
    assert_eq!(note.kind, NotificationType::Info);
    assert!(note.text.contains("Existing credentials were not changed."));
    assert_eq!(flow.cancel_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn login_dialog_cancel_reports_settled_failure() {
    let _guard = styles::test_lock();
    let flow = FakeLoginFlow::new("https://example.com/auth");
    flow.state.lock().unwrap().1 = Some(AuthError::Other("token exchange 500".to_string()));
    let flow_for_start = Arc::clone(&flow);
    let mut d_box = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(
            None,
            Some(Arc::new(move |_| {
                Ok(Arc::clone(&flow_for_start) as Arc<dyn LoginFlow>)
            })),
        ),
        Vec::new(),
    );
    let d = d_box.as_any_mut().downcast_mut::<LoginDialog>().unwrap();
    let _ = start_dialog_to_authorizing(d);

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE))));
    let msgs = run_non_tick_cmds(cmd);
    let note = msgs
        .iter()
        .find_map(|m| m.downcast_ref::<ShowMsg>())
        .unwrap();
    assert_eq!(note.kind, NotificationType::Error);
    assert!(note.text.contains("token exchange 500"));
}

#[test]
fn login_dialog_cancel_after_commit_reports_success() {
    let _guard = styles::test_lock();
    let flow = FakeLoginFlow::new("https://example.com/auth");
    flow.state.lock().unwrap().0 = Some(LoginOutcome {
        account_label: "alice@example.com".to_string(),
    });
    let flow_for_start = Arc::clone(&flow);
    let mut d_box = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(
            None,
            Some(Arc::new(move |_| {
                Ok(Arc::clone(&flow_for_start) as Arc<dyn LoginFlow>)
            })),
        ),
        vec![with_login_success_command(cmd_handler("ok_marker"))],
    );
    let d = d_box.as_any_mut().downcast_mut::<LoginDialog>().unwrap();
    let _ = start_dialog_to_authorizing(d);

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE))));
    let msgs = run_non_tick_cmds(cmd);
    let note = msgs
        .iter()
        .find_map(|m| m.downcast_ref::<ShowMsg>())
        .unwrap();
    assert_eq!(note.kind, NotificationType::Success);
    assert!(note.text.contains("alice@example.com"));
    assert!(msgs
        .iter()
        .any(|m| m.downcast_ref::<&str>() == Some(&"ok_marker")));
}

#[test]
fn login_dialog_scoped_close_does_not_pop_newly_stacked_dialog() {
    let _guard = styles::test_lock();
    let flow = FakeLoginFlow::new("https://example.com/auth");
    let flow_for_start = Arc::clone(&flow);
    let mut mgr = dialog::new();
    let login = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(
            None,
            Some(Arc::new(move |_| {
                Ok(Arc::clone(&flow_for_start) as Arc<dyn LoginFlow>)
            })),
        ),
        Vec::new(),
    );
    let owner = &*login as *const dyn Dialog as *const () as usize;
    let _ = mgr.update(Box::new(OpenDialogMsg {
        model: login,
        originating_event: None,
    }));
    let _ = mgr.update(Box::new(OpenDialogMsg {
        model: new_exit_confirmation_dialog(),
        originating_event: None,
    }));
    let _ = mgr.update(Box::new(CloseLoginDialogMsg { owner }));
    let dm = mgr.as_any_mut().downcast_mut::<DialogManager>().unwrap();
    assert!(dm.open());
    assert!(dm.top_dialog().unwrap().is_exit_confirmation());
}

#[test]
fn login_dialog_error_closes_cleanly_and_owner_filter_isolates_messages() {
    let _guard = styles::test_lock();
    let mut d_box = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(
            None,
            Some(Arc::new(|_| {
                Err(AuthError::Other("port 1455 busy".to_string()))
            })),
        ),
        Vec::new(),
    );
    let d = d_box.as_any_mut().downcast_mut::<LoginDialog>().unwrap();
    let init_cmd = d.init();
    for m in run_non_tick_cmds(init_cmd) {
        let _ = d.update(m);
    }
    assert_eq!(d.step, LoginStep::Error);
    assert!(normalize_dialog_view(&d.view()).contains("port 1455 busy"));

    // Foreign tick is ignored.
    let cmd = d.update(Box::new(LoginTickMsg { owner: 12345 }));
    assert!(cmd.is_none());

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = run_non_tick_cmds(cmd);
    assert!(msgs.iter().any(|m| m.is::<CloseLoginDialogMsg>()));
}

#[test]
fn login_dialog_spinner_advances_from_elapsed_time() {
    let _guard = styles::test_lock();
    let base = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let now_val = Arc::new(Mutex::new(base));
    let now_clone = Arc::clone(&now_val);

    let flow = FakeLoginFlow::new("https://example.com/auth");
    let flow_for_start = Arc::clone(&flow);
    let mut d_box = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(
            None,
            Some(Arc::new(move |_| {
                Ok(Arc::clone(&flow_for_start) as Arc<dyn LoginFlow>)
            })),
        ),
        Vec::new(),
    );
    let d = d_box.as_any_mut().downcast_mut::<LoginDialog>().unwrap();
    d.now = Box::new(move || *now_clone.lock().unwrap());
    let _ = start_dialog_to_authorizing(d);

    let owner = d as *const LoginDialog as usize;
    *now_val.lock().unwrap() = base + Duration::from_millis(500);
    let _ = d.update(Box::new(LoginTickMsg { owner }));
    assert!(d.frame > 0);
}

#[test]
fn login_dialog_manager_close_all_cancels_flow() {
    let _guard = styles::test_lock();
    let flow = FakeLoginFlow::new("https://example.com/auth");
    let flow_for_start = Arc::clone(&flow);
    let mut mgr = dialog::new();
    let login = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(
            None,
            Some(Arc::new(move |_| {
                Ok(Arc::clone(&flow_for_start) as Arc<dyn LoginFlow>)
            })),
        ),
        Vec::new(),
    );
    let init_cmd = mgr.update(Box::new(OpenDialogMsg {
        model: login,
        originating_event: None,
    }));
    for m in run_non_tick_cmds(init_cmd) {
        let _ = mgr.update(m);
    }
    let _ = mgr.update(Box::new(CloseAllDialogsMsg));
    let deadline = std::time::Instant::now() + Duration::from_secs(1);
    while flow.cancel_calls.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(flow.cancel_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn login_dialog_sanitizes_control_sequences_in_error_body() {
    let _guard = styles::test_lock();
    let mut d_box = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(
            None,
            Some(Arc::new(|_| {
                Err(AuthError::Other("\x1b[31mbad\x07\nmsg".to_string()))
            })),
        ),
        Vec::new(),
    );
    let d = d_box.as_any_mut().downcast_mut::<LoginDialog>().unwrap();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 30,
    }));
    let init_cmd = d.init();
    for m in run_non_tick_cmds(init_cmd) {
        let _ = d.update(m);
    }
    let view = ansi::strip(&d.view());
    assert!(view.contains("bad"));
    assert!(view.contains("msg"));
    assert!(!view.contains('\x07'));
}

fn fake_start(flow: &Arc<FakeLoginFlow>) -> Option<StartFn> {
    let flow = Arc::clone(flow);
    Some(Arc::new(move |_| {
        Ok(Arc::clone(&flow) as Arc<dyn LoginFlow>)
    }))
}

fn esc() -> Msg {
    Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE)))
}

#[test]
fn login_dialog_cancel_does_not_wait_for_commit() {
    let _guard = styles::test_lock();
    let flow = FakeLoginFlow::new("https://example.test/authorize");
    let mut d_box = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(Some(LoginStatus::default()), fake_start(&flow)),
        Vec::new(),
    );
    let d = d_box.as_any_mut().downcast_mut::<LoginDialog>().unwrap();
    let _ = start_dialog_to_authorizing(d);

    // Hold the flow lock (credentials being saved) on a helper thread; the
    // timeout keeps a blocking Esc from deadlocking the test.
    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let holder_flow = Arc::clone(&flow);
    let holder = std::thread::spawn(move || {
        let mut g = holder_flow.state.lock().unwrap();
        locked_tx.send(()).unwrap();
        let _ = release_rx.recv_timeout(Duration::from_secs(2));
        g.0 = Some(LoginOutcome {
            account_label: "committed".to_string(),
        });
    });
    locked_rx.recv().unwrap();

    let started = Instant::now();
    let cmd = d.update(esc());
    let elapsed = started.elapsed();
    let _ = release_tx.send(());
    holder.join().unwrap();
    assert!(
        elapsed < Duration::from_secs(2),
        "Esc blocked the UI while credentials were being saved"
    );

    let msgs = collect_msgs(cmd);
    assert!(msgs[0].is::<CloseLoginDialogMsg>());
    assert!(msgs[1]
        .downcast_ref::<ShowMsg>()
        .unwrap()
        .text
        .contains("committed"));
}

struct ListenerLoginFlow {
    inner: Arc<FakeLoginFlow>,
    listener: Mutex<Option<TcpListener>>,
}

impl LoginFlow for ListenerLoginFlow {
    fn auth_url(&self) -> String {
        self.inner.auth_url()
    }

    fn open_browser(&self, ctx: &Context) -> Result<(), AuthError> {
        self.inner.open_browser(ctx)
    }

    fn wait(&self, ctx: &Context) -> Result<LoginOutcome, AuthError> {
        self.inner.wait(ctx)
    }

    fn cancel(&self) -> Result<LoginOutcome, AuthError> {
        drop(self.listener.lock().unwrap().take());
        self.inner.cancel()
    }

    fn close(&self) -> Result<(), AuthError> {
        drop(self.listener.lock().unwrap().take());
        self.inner.close()
    }
}

#[test]
fn login_dialog_cancel_during_startup_closes_listener_without_message_delivery() {
    let _guard = styles::test_lock();
    let ln = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = ln.local_addr().unwrap();

    let inner = FakeLoginFlow::new("https://auth.openai.com/oauth/authorize?state=startupcancel");
    let flow = Arc::new(ListenerLoginFlow {
        inner: Arc::clone(&inner),
        listener: Mutex::new(Some(ln)),
    });

    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let entered_tx = Mutex::new(Some(entered_tx));
    let release_rx = Mutex::new(release_rx);
    let flow_for_start = Arc::clone(&flow);
    let start: StartFn = Arc::new(move |_| {
        drop(entered_tx.lock().unwrap().take());
        let _ = release_rx.lock().unwrap().recv();
        Ok(Arc::clone(&flow_for_start) as Arc<dyn LoginFlow>)
    });
    let login = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(Some(LoginStatus::default()), Some(start)),
        Vec::new(),
    );

    let mut mgr = dialog::new();
    let _ = mgr.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 40,
    }));
    let open_cmd = mgr.update(Box::new(OpenDialogMsg {
        model: login,
        originating_event: None,
    }));
    let start_done = std::thread::spawn(move || run_non_tick_cmds(open_cmd).len());

    // Dropping the sender signals that Start has been entered.
    let _ = entered_rx.recv();

    // Esc removes the dialog before LoginStartedMsg is ever delivered.
    let esc_cmd = mgr.update(esc());
    for m in collect_msgs(esc_cmd) {
        let _ = mgr.update(m);
    }
    let dm = mgr.as_any_mut().downcast_mut::<DialogManager>().unwrap();
    assert!(!dm.open(), "dialog should be removed from manager");

    release_tx.send(()).unwrap();
    let _ = start_done.join().unwrap();

    assert_eq!(
        inner.close_calls.load(Ordering::SeqCst),
        1,
        "cancelled startup must close the bound flow even if LoginStartedMsg is dropped"
    );
    let rebound = TcpListener::bind(addr)
        .expect("callback port must be released and rebindable after cancelled startup");
    drop(rebound);
}

#[test]
fn login_dialog_success_view_qualifies_env_override() {
    let _guard = styles::test_lock();
    let flow = FakeLoginFlow::new("https://auth.openai.com/oauth/authorize?state=overrideenv");
    let status = LoginStatus {
        signed_in: true,
        account_label: "old@example.com".to_string(),
        env_override_active: true,
        ..Default::default()
    };
    let mut d_box = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(Some(status), fake_start(&flow)),
        Vec::new(),
    );
    let d = d_box.as_any_mut().downcast_mut::<LoginDialog>().unwrap();
    let _ = d.set_size(90, 40);

    let wait_cmd = start_dialog_to_authorizing(d);
    flow.send_result(Ok(LoginOutcome {
        account_label: "new@example.com".to_string(),
    }));
    for m in run_non_tick_cmds(wait_cmd) {
        let _ = d.update(m);
    }

    let normalized = normalize_dialog_view(&d.view());
    assert!(normalized.contains("An explicit token (CHATGPT_OAUTH_TOKEN or token_key)"));
}

#[test]
fn login_dialog_warns_shared_scope_before_authorization() {
    let _guard = styles::test_lock();
    const REALISTIC_AUTH_URL: &str = "https://auth.openai.com/oauth/authorize?response_type=code&client_id=app_EMoamEEZ73f0CkXaXp7hrann&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback&scope=openid+profile+email+offline_access&code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&code_challenge_method=S256&id_token_add_organizations=true&codex_cli_simplified_flow=true&state=0123456789abcdef0123456789abcdef";
    let replaces: &[&str] = &[
        "replaces shared login for all tabs & processes",
        "Esc cancels",
        "https://auth.openai.com/oauth/authorize",
        "Esc cancel",
    ];
    let replaces_unreadable: &[&str] = &[
        "replaces unreadable shared login for all tabs & processes",
        "Esc cancels",
        "https://auth.openai.com/oauth/authorize",
        "Esc cancel",
    ];
    let cases: Vec<(&str, LoginStatus, &[&str], &[&str])> = vec![
        (
            "signed in with account label",
            LoginStatus {
                signed_in: true,
                account_label: "alice@example.com (pro)".to_string(),
                ..Default::default()
            },
            replaces,
            &["alice@example.com (pro)"],
        ),
        (
            "signed in without label",
            LoginStatus {
                signed_in: true,
                ..Default::default()
            },
            replaces,
            &[],
        ),
        (
            "corrupt credentials",
            LoginStatus {
                corrupt: true,
                ..Default::default()
            },
            replaces_unreadable,
            &[],
        ),
        (
            "unreadable credentials",
            LoginStatus {
                unreadable: true,
                ..Default::default()
            },
            replaces_unreadable,
            &[],
        ),
        (
            "fresh sign in",
            LoginStatus::default(),
            &[
                "Shared login applies to all tabs & processes",
                "https://auth.openai.com/oauth/authorize",
                "Esc cancel",
            ],
            &[],
        ),
    ];

    for (name, status, initial_wants, scrolled_wants) in cases {
        let start: StartFn =
            Arc::new(|_| Ok(FakeLoginFlow::new(REALISTIC_AUTH_URL) as Arc<dyn LoginFlow>));
        let mut d_box = new_login_dialog(
            Context::background(),
            chatgpt_test_provider(Some(status), Some(start)),
            Vec::new(),
        );
        let d = d_box.as_any_mut().downcast_mut::<LoginDialog>().unwrap();
        // Compact 60x16 with a production-length URL: the shared-scope warning
        // must be visible before the user can press o/c/p.
        let _ = d.set_size(60, 16);
        let init_cmd = d.init();
        for m in run_non_tick_cmds(init_cmd) {
            let _ = d.update(m);
        }
        assert_eq!(d.step, LoginStep::Authorizing, "{name}");

        let initial = d.view();
        assert!(lipgloss::height(&initial) <= 16, "{name}");
        assert!(lipgloss::width(&initial) <= 60, "{name}");
        let plain_initial = normalize_dialog_view(&initial);
        for want in initial_wants {
            assert!(
                plain_initial.contains(want),
                "{name}: missing {want:?} in {plain_initial:?}"
            );
        }

        if !scrolled_wants.is_empty() {
            let mut all_frames = plain_initial.clone();
            for _ in 0..30 {
                let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
                all_frames.push(' ');
                all_frames.push_str(&normalize_dialog_view(&d.view()));
            }
            for want in scrolled_wants {
                assert!(all_frames.contains(want), "{name}: missing {want:?}");
            }
        }
        d.close();
    }
}

#[test]
fn login_dialog_cancel_prevents_queued_browser_launch_and_reports_pending_copy() {
    let _guard = styles::test_lock();
    let flow = FakeLoginFlow::new("https://auth.openai.com/oauth/authorize?state=safe");
    let mut d_box = new_login_dialog(
        Context::background(),
        chatgpt_test_provider(Some(LoginStatus::default()), fake_start(&flow)),
        Vec::new(),
    );
    let d = d_box.as_any_mut().downcast_mut::<LoginDialog>().unwrap();
    let _ = d.set_size(75, 20);
    let _ = start_dialog_to_authorizing(d);
    let _ = d.update(Box::new(KeyPressMsg(Key::rune('p'))));
    let copy_cmd = d.update(Box::new(KeyPressMsg(Key::rune('c'))));
    assert!(!copy_cmd.is_none());
    let plain = normalize_dialog_view(&d.view());
    assert!(plain.contains("Copying"));
    assert!(!plain.contains("Copied"));

    let browser = d.update(Box::new(KeyPressMsg(Key::rune('o'))));
    assert!(!browser.is_none());
    let _ = d.update(esc());
    let msgs = collect_msgs(browser);
    let result = msgs[0].downcast_ref::<LoginBrowserOpenedMsg>().unwrap();
    assert_eq!(result.err, Some(AuthError::Canceled));
    assert_eq!(flow.browser_calls.load(Ordering::SeqCst), 0);
}
