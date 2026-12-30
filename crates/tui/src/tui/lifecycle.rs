//! Lifecycle, chrome and terminal-handoff parts of
//! `docker-agent/pkg/tui/tui.go` (window title, quit/cleanup, external
//! editor, terminal processes, lean indicator, resize grip) and
//! `handlers.go` (`startShell`).

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use crate::animation;
use crate::components::notification;
use crate::components::spinner::{Mode as SpinnerMode, Spinner};
use crate::core::layout::Model as _;
use crate::internal::{editorname, resizegrip};
use crate::lipgloss;
use crate::messages::{FocusPanel, RequestFocusMsg, TabInfo};
use crate::page::chat;
use crate::service::PauseState;
use crate::styles;
use crate::tea::{self, Cmd, Msg};

use super::model::AppModel;

/// Go `resizeHandleWidth`.
pub(crate) const RESIZE_HANDLE_WIDTH: usize = 8;
/// Go `appPaddingHorizontal`.
pub(crate) const APP_PADDING_HORIZONTAL: usize = 2 * styles::APP_PADDING;
/// Go `defaultShutdownTimeout`.
pub(crate) const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

type ExecCallback = Box<dyn FnOnce(Option<String>) -> Option<Msg> + Send>;

/// Go `terminalExecMsg`: the handoff runs after animations were paused.
pub(crate) struct TerminalExecMsg {
    pub(crate) command: Command,
    pub(crate) callback: ExecCallback,
}

/// Go `execTerminalProcess` (`tea.ExecProcess`): runs `cmd` with the
/// terminal released, then reports through `callback`.
pub(crate) fn exec_terminal_process(
    command: Command,
    callback: impl FnOnce(Option<String>) -> Option<Msg> + Send + 'static,
) -> Cmd {
    let msg = TerminalExecMsg {
        command,
        callback: Box::new(callback),
    };
    Cmd::new(async move { Some(tea::msg(msg)) })
}

/// Runs a terminal handoff on a blocking thread.
pub(crate) fn run_terminal_exec(msg: TerminalExecMsg) -> Cmd {
    let TerminalExecMsg {
        mut command,
        callback,
    } = msg;
    Cmd::new(async move {
        let err = tokio::task::spawn_blocking(move || {
            super::terminal::release_terminal();
            let status = command
                .stdin(Stdio::inherit())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .status();
            super::terminal::restore_terminal();
            match status {
                Ok(s) if s.success() => None,
                Ok(s) => Some(format!("{s}")),
                Err(e) => Some(e.to_string()),
            }
        })
        .await
        .unwrap_or_else(|e| Some(e.to_string()));
        callback(err)
    })
}

/// Go `tea.Suspend` handling: stops the process with SIGTSTP while the
/// terminal is released, then resumes.
pub(crate) fn suspend_process() -> Cmd {
    Cmd::new(async move {
        let _ = tokio::task::spawn_blocking(|| {
            super::terminal::release_terminal();
            #[cfg(unix)]
            // SAFETY: raise(3) delivers SIGTSTP to this process.
            unsafe {
                libc::raise(libc::SIGTSTP);
            }
            super::terminal::restore_terminal();
        })
        .await;
        Some(tea::msg(tea::ResumeMsg))
    })
}

/// Go `newWorkingSpinner`.
pub(crate) fn new_working_spinner(ar: &Arc<animation::Runtime>) -> Spinner {
    Spinner::new_themed(Arc::clone(ar), SpinnerMode::SpinnerOnly, || {
        styles::current().spinner_dots_highlight_style.clone()
    })
}

/// Go `formatWindowTitle`.
pub(crate) fn format_window_title(
    elapsed: Duration,
    app_name: &str,
    session_title: &str,
    working: bool,
) -> String {
    let mut title = app_name.to_string();
    if !session_title.is_empty() {
        title = format!("{session_title} - {app_name}");
    }
    if working {
        title = format!("{} {title}", animation::CHAT.frame_at(elapsed));
    }
    title
}

/// Go `anyRunningTab`.
pub(crate) fn any_running_tab(tabs: &[TabInfo]) -> bool {
    tabs.iter().any(|t| t.is_running)
}

/// Go `toFullscreenView`.
pub(crate) fn to_fullscreen_view(
    content: String,
    window_title: String,
    working: bool,
    lean_mode: bool,
) -> tea::View {
    let mut view = tea::View::new(content);
    view.alt_screen = !lean_mode;
    view.window_title = window_title;
    if working {
        view.progress_bar = Some(tea::new_progress_bar(
            tea::ProgressBarState::Indeterminate,
            0,
        ));
    }
    view
}

/// Go `lipgloss.PlaceVertical(height, lipgloss.Bottom, s)`.
pub(crate) fn place_bottom(height: usize, s: &str) -> String {
    let lines = s.split('\n').count();
    if lines >= height {
        return s.to_string();
    }
    format!("{}{s}", "\n".repeat(height - lines))
}

/// Go `externalEditorCallback`: reads the edited file back into the editor.
fn external_editor_result(tmp_path: &str, err: Option<String>) -> Result<String, String> {
    if let Some(err) = err {
        let _ = std::fs::remove_file(tmp_path);
        return Err(format!("Editor error: {err}"));
    }
    let content = std::fs::read_to_string(tmp_path);
    let _ = std::fs::remove_file(tmp_path);
    let content = content.map_err(|e| format!("Failed to read edited file: {e}"))?;
    // Trim the trailing newline editors often add.
    let c = content.strip_suffix('\n').unwrap_or(&content);
    Ok(if c.trim().is_empty() {
        String::new()
    } else {
        c.to_string()
    })
}

/// Result of the external editor (applied in update, where the editor lives).
pub(crate) struct ExternalEditorDoneMsg {
    pub(crate) editor_id: u64,
    pub(crate) result: Result<String, String>,
}

impl AppModel {
    /// Go `windowTitle`.
    pub(crate) fn window_title(&self) -> String {
        let (title, working) = self.active_tab().map_or((String::new(), false), |t| {
            (t.session_state.session_title(), t.chat_page.is_working())
        });
        format_window_title(self.ar.now(), &self.app_name, &title, working)
    }

    /// Go `quitCmd`: resets DEC mode 2031 when the auto theme enabled it.
    pub(crate) fn quit_cmd(&mut self) -> Cmd {
        self.notification_stopped = true;
        self.notification.reset_avoidance();
        let status_cmd = self.retire_program_status();
        self.pane_hidden = false;
        self.tmux_visibility_probe = None;
        self.visibility_generation += 1;
        if !self.light_dark_mode_set {
            return tea::sequence(vec![status_cmd, tea::quit()]);
        }
        self.light_dark_mode_set = false;
        tea::sequence(vec![
            status_cmd,
            tea::raw(RESET_MODE_LIGHT_DARK),
            tea::quit(),
        ])
    }

    /// Go `shutdownTimeoutOrDefault`.
    pub(crate) fn shutdown_timeout_or_default(&self) -> Duration {
        if self.shutdown_timeout.is_zero() {
            DEFAULT_SHUTDOWN_TIMEOUT
        } else {
            self.shutdown_timeout
        }
    }

    /// Go `cleanupManagedResources`: once-guarded shutdown of resources the
    /// TUI owns.
    pub(crate) fn cleanup_managed_resources(&mut self) {
        if self.managed_cleanup_done {
            return;
        }
        self.managed_cleanup_done = true;
        if let Some(display) = &self.markdown {
            display.stop();
        }
        self.markdown_done.cancel();
        self.login_ctx.cancel.cancel();
        self.theme_cancel.cancel();
        self.supervisor.shutdown();
    }

    /// Go `Shutdown`.
    pub(crate) fn shutdown_model(&mut self) {
        self.cleanup_managed_resources();
    }

    /// Go `cleanupAll`: once-guarded; the managed resources shut down in the
    /// background so a wedged toolset cannot freeze the exit, with a
    /// force-exit safety net when a program is attached.
    pub(crate) fn cleanup_all(&mut self) {
        if self.cleanup_all_done {
            return;
        }
        self.cleanup_all_done = true;
        self.composer.motion.cancel();
        let _ = self
            .dialog_mgr
            .update(tea::msg(crate::dialog::common::dialog::CloseAllDialogsMsg));
        for tab in self.tabs.values_mut() {
            tab.editor.cleanup();
        }
        for tab in self.tabs.values_mut() {
            chat::cleanup(tab.chat_page.as_mut());
        }
        if let Some(display) = &self.markdown {
            display.stop();
        }
        self.markdown_done.cancel();
        self.login_ctx.cancel.cancel();
        self.theme_cancel.cancel();
        self.managed_cleanup_done = true;
        let supervisor = self.supervisor.clone_handle();
        let cleanup = self.exit_cleanup.take();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            supervisor.shutdown();
            if let Some(cb) = cleanup {
                cb();
            }
            let _ = done_tx.send(());
        });
        // Without a program there is no renderer to deadlock.
        if self.program.take().is_none() {
            return;
        }
        let timeout = self.shutdown_timeout_or_default();
        let exit = self.exit_func.clone();
        std::thread::spawn(move || {
            if done_rx.recv_timeout(timeout).is_err() {
                tracing::warn!("Graceful shutdown timed out, forcing exit");
                super::terminal::release_terminal();
                match exit {
                    Some(f) => f(0),
                    None => std::process::exit(0),
                }
            }
        });
    }

    /// Go `openExternalEditor`.
    pub(crate) fn open_external_editor(&mut self) -> Cmd {
        let Some(tab) = self.tabs.get(&self.active_tab_id) else {
            return Cmd::none();
        };
        let content = tab.editor.value();
        let editor_id = tab.editor.instance_id;
        let tmp_path = match super::plans::plan_draft_file("cagent-*.md", &content) {
            Ok(p) => p,
            Err(err) => {
                return notification::error_cmd(format!("Failed to create temp file: {err}"))
            }
        };
        let cmd = editorname::command(&tmp_path);
        exec_terminal_process(cmd, move |err| {
            Some(tea::msg(ExternalEditorDoneMsg {
                editor_id,
                result: external_editor_result(&tmp_path, err),
            }))
        })
    }

    /// Applies the external editor result to the editor that started it.
    pub(crate) fn handle_external_editor_done(&mut self, msg: ExternalEditorDoneMsg) -> Cmd {
        match msg.result {
            Err(text) => notification::error_cmd(text),
            Ok(content) => {
                if let Some(tab) = self
                    .tabs
                    .values_mut()
                    .find(|t| t.editor.instance_id == msg.editor_id)
                {
                    tab.editor.set_value(&content);
                }
                // Ctrl+g works from any panel, so the editor takes focus.
                crate::core::cmd_handler(RequestFocusMsg {
                    target: FocusPanel::Editor,
                    click_x: 0,
                    click_y: 0,
                })
            }
        }
    }

    /// Go `startShell`: an interactive shell in the active working directory.
    pub(crate) fn start_shell(&mut self) -> Cmd {
        let (program, args, (env_key, env_val)) = ruagent_support::shellpath::interactive_shell_cmd(
            &format!("Type 'exit' to return to {}", self.app_name),
        );
        let mut cmd = Command::new(program);
        cmd.args(args).env(env_key, env_val);
        if let Some(r) = self.supervisor.get_runner(&self.supervisor.active_id()) {
            let wd = r.lock().unwrap().working_dir.clone();
            if !wd.is_empty() {
                cmd.current_dir(wd);
            }
        }
        exec_terminal_process(cmd, |_| None)
    }

    /// Go `renderLeanWorkingIndicator`.
    pub(crate) fn render_lean_working_indicator(&mut self) -> String {
        let st = styles::current();
        let inner = self.width.saturating_sub(APP_PADDING_HORIZONTAL);
        let (pause, queue) = self.active_tab().map_or((PauseState::None, 0), |t| {
            (t.session_state.pause_state(), t.chat_page.queue_length())
        });
        let spin = self.working_spinner.view();
        let line = match pause {
            PauseState::Paused => format!(
                "{} {}",
                st.warning_style.render("⏸ Paused"),
                st.muted_style.render("(/pause to resume)")
            ),
            PauseState::Pausing => format!(
                "{spin} {}",
                st.warning_style
                    .render("Pausing… (finishing current request)")
            ),
            PauseState::None => {
                let text = if queue > 0 {
                    format!("Working\u{2026} ({queue} queued)")
                } else {
                    "Working\u{2026}".to_string()
                };
                format!("{spin} {}", st.spinner_dots_highlight_style.render(&text))
            }
        };
        lipgloss::new_style()
            .padding(&[0, styles::APP_PADDING])
            .width(inner + APP_PADDING_HORIZONTAL)
            .render(&line)
    }

    /// Go `renderResizeHandle`.
    pub(crate) fn render_resize_handle(&self, width: usize) -> String {
        let inner = width.saturating_sub(APP_PADDING_HORIZONTAL);
        if inner == 0 {
            return String::new();
        }
        let (left, end) = resizegrip::segment(inner, RESIZE_HANDLE_WIDTH);
        let line = format!(
            "{}{}{}",
            " ".repeat(left),
            self.composer_grip.render("─", end - left),
            " ".repeat(inner - end)
        );
        lipgloss::new_style()
            .padding(&[0, styles::APP_PADDING])
            .render(&line)
    }

    /// Go `composerResizeHit`.
    pub(crate) fn composer_resize_hit(&self, x: i32, y: i32) -> bool {
        if self.lean_mode
            || self.dialog_mgr.open()
            || !self.ready
            || self.err.is_some()
            || self.composer.separator_rows == 0
        {
            return false;
        }
        let d = self.composer_dock();
        d.width > APP_PADDING_HORIZONTAL
            && d.contains_x(x)
            && y == d.separator_top as i32
            && (y as usize) < self.height
    }

    /// Go `updateComposerGrip`.
    pub(crate) fn update_composer_grip(&mut self, x: i32, y: i32) -> Cmd {
        let resizing = self
            .active_tab()
            .is_some_and(|t| chat::is_resizing_sidebar(t.chat_page.as_ref()));
        let on_edge = self.composer_resize_hit(x, y) && !resizing;
        let mut on_grip = false;
        if on_edge && !self.is_dragging {
            let d = self.composer_dock();
            let (left, end) = resizegrip::segment(
                d.width.saturating_sub(APP_PADDING_HORIZONTAL),
                RESIZE_HANDLE_WIDTH,
            );
            let x = x - styles::APP_PADDING as i32;
            on_grip = x >= left as i32 && x < end as i32;
        }
        self.composer_grip.set(on_edge, on_grip, self.is_dragging)
    }

    /// Go `resetResizeGrips`.
    pub(crate) fn reset_resize_grips(&mut self) {
        self.is_dragging = false;
        self.composer_grip.reset();
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            chat::reset_sidebar_grip(tab.chat_page.as_mut());
            chat::reset_banner(tab.chat_page.as_mut());
        }
    }

    /// Go `pointBanner`.
    pub(crate) fn point_banner(&mut self, x: i32, y: i32, click: bool) -> Cmd {
        let blocked = self.lean_mode
            || self.pane_hidden
            || !self.ready
            || self.err.is_some()
            || self.dialog_mgr.open()
            || self.completions.open()
            || self.notification.open()
            || self.tour.is_active()
            || self.is_dragging;
        let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
            return Cmd::none();
        };
        if blocked
            || chat::is_resizing_sidebar(tab.chat_page.as_ref())
            || tab.chat_page.is_selecting()
        {
            return chat::leave_banner(tab.chat_page.as_mut());
        }
        chat::point_banner(tab.chat_page.as_mut(), x, y, click)
    }

    /// Go `syncBannerSnow`: only the on-screen page keeps the snow ticking.
    pub(crate) fn sync_banner_snow(&mut self, previous_tab: &str) -> Cmd {
        let now = std::time::SystemTime::now();
        if previous_tab != self.active_tab_id {
            if let Some(tab) = self.tabs.get_mut(previous_tab) {
                let _ = chat::sync_banner_snow_enabled(tab.chat_page.as_mut(), now, false);
            }
        }
        let enabled = self.ready && !self.pane_hidden && !self.lean_mode && self.err.is_none();
        self.tabs
            .get_mut(&self.active_tab_id)
            .map_or_else(Cmd::none, |t| {
                chat::sync_banner_snow_enabled(t.chat_page.as_mut(), now, enabled)
            })
    }
}

/// `ansi.SetModeLightDark` (DEC mode 2031).
pub(crate) const SET_MODE_LIGHT_DARK: &str = "\x1b[?2031h";
/// `ansi.ResetModeLightDark`.
pub(crate) const RESET_MODE_LIGHT_DARK: &str = "\x1b[?2031l";
