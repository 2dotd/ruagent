//! Port of `docker-agent/pkg/leantui/leantui.go` (`Config`, `Run`, `Model`, `readKeys`).

use std::collections::HashSet;
use std::fs::File;
use std::io::{IsTerminal, Read, Write};
use std::ops::{Deref, DerefMut};
use std::os::fd::AsFd;
use std::sync::atomic::Ordering;
use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use ruagent_app::app::App;
use ruagent_app::subscriber::SubscribeOptions;
use ruagent_core::context::Context;
use ruagent_platform::userconfig;
use ruagent_runtime::runtime::event::Event;
use ruagent_support::gitbranch;
use ruagent_support::programstatus::Reporter;
use ruagent_support::sound;
use ruagent_tui::animation::CHAT_SPINNER_FRAME_DURATION;
use ruagent_tui::service::SessionState;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::banner::{render_banner, BANNER_LEFT_PADDING, BANNER_TOP_PADDING};
use crate::elicitation::default_open_browser;
use crate::events::{EventHooks, EventState, LeanEvent, LeanEventInner};
use crate::settings::{LeanSettings, SendMode};
use crate::shims::history::History;
use crate::shims::markdowntransform::Display as MarkdownDisplay;
use crate::side_query::SideQueryDone;
use crate::ui::keys::{InputParser, Key, KeyType};
use crate::ui::renderer::Renderer;
use crate::ui::screen::Screen;
use crate::ui::style::st_muted;
use crate::ui::terminal::Terminal;
use crate::update::split_command;

pub const DEFAULT_APP_NAME: &str = "docker agent";

/// Wires the lean TUI to a prepared `App` and the initial run parameters (`Config`).
pub struct Config {
    pub app: Arc<App>,
    pub working_dir: String,
    pub cleanup: Option<Box<dyn FnOnce() + Send>>,
    pub history: Option<History>,

    pub first_message: Option<String>,
    pub first_message_attachment: String,
    pub queued_messages: Vec<String>,

    pub app_name: String,
    pub disabled_commands: Vec<String>,
    pub render_images: Option<bool>,
    /// Displays the ASCII-art welcome banner. Defaults to true when `None`.
    pub show_banner: Option<bool>,
    /// Overrides the ASCII-art welcome banner.
    pub banner: Option<Vec<String>>,
}

pub(crate) type SoundHook = Box<dyn Fn(&Context, sound::Event) + Send>;
pub(crate) type WindowTitleHook = Box<dyn FnMut(&str)>;
pub(crate) type PostHook = Arc<dyn Fn(SideQueryDone) + Send + Sync>;

pub(crate) type CancelFn = Arc<dyn Fn() -> bool + Send + Sync>;

/// Controller state machine (`model` in `leantui.go`).
#[allow(dead_code)]
pub(crate) struct Model {
    pub(crate) program_status_reporter: Option<Reporter>,
    pub(crate) program_status_probe: bool,
    pub(crate) program_status_supported: bool,
    pub(crate) program_status_unsupported: bool,
    pub(crate) program_status_writer: Option<Box<dyn Write + Send>>,
    pub(crate) app: Option<Arc<App>>,
    pub(crate) term: Option<Terminal>,
    pub(crate) r: Renderer,

    pub(crate) width: usize,
    pub(crate) height: usize,

    pub(crate) markdown: Option<Arc<MarkdownDisplay>>,

    pub(crate) play_sound: Option<SoundHook>,
    pub(crate) spinner_elapsed: Duration,
    pub(crate) spinner_sampled_at: Option<Instant>,
    pub(crate) spinner_active: bool,
    pub(crate) run_cancel: Option<Context>,

    pub(crate) quitting: bool,
    pub(crate) window_title_set: bool,
    pub(crate) set_window_title: Option<WindowTitleHook>,
    pub(crate) banner: Option<Vec<String>>,
    pub(crate) disabled_commands: HashSet<String>,
    pub(crate) image_support: bool,
    pub(crate) send_mode: SendMode,
    pub(crate) settings: Option<LeanSettings>,
    /// Drops the ASCII-art welcome banner; `false` keeps it.
    pub(crate) hide_banner: bool,
    /// Delivers an internal event from a background task to the main loop.
    pub(crate) post: Option<PostHook>,

    pub(crate) ev: EventState,
}

impl Deref for Model {
    type Target = EventState;
    fn deref(&self) -> &Self::Target {
        &self.ev
    }
}

impl DerefMut for Model {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.ev
    }
}

impl Model {
    /// Constructs a `Model` wired to `term`, `renderer_writer`, and `cfg` (`newModel`).
    pub(crate) fn new(
        term: Terminal,
        renderer_writer: Box<dyn Write>,
        cfg: &mut Config,
    ) -> Self {
        let (w, h) = term.size();
        let app_name = if cfg.app_name.is_empty() {
            DEFAULT_APP_NAME.to_string()
        } else {
            cfg.app_name.clone()
        };
        let disabled_commands: HashSet<String> = cfg
            .disabled_commands
            .iter()
            .map(|c| c.trim_start_matches('/').to_string())
            .collect();

        let sess = cfg.app.session();
        let (session_state, root_session_id) = {
            let guard = sess.read().expect("session lock poisoned");
            (Arc::new(SessionState::new(Some(&*guard))), guard.id.clone())
        };

        let render_images = cfg.render_images.unwrap_or(true);
        let branch = gitbranch::current(&cfg.working_dir);
        let mut screen = Screen::new(&cfg.working_dir, &branch, "", cfg.history.take());
        let uc = userconfig::get();
        screen
            .transcript
            .set_full_file_preview(uc.lean_full_file_preview);

        let mut ev = EventState::new(&cfg.working_dir, &branch, "");
        ev.screen = screen;
        ev.session_state = session_state;
        ev.render_images = render_images;
        ev.app_name = app_name;
        ev.root_session_id = root_session_id;

        Self {
            program_status_reporter: None,
            program_status_probe: false,
            program_status_supported: false,
            program_status_unsupported: false,
            program_status_writer: None,
            app: Some(Arc::clone(&cfg.app)),
            term: Some(term),
            r: Renderer::new(renderer_writer, w, h),
            width: w,
            height: h,
            markdown: None,
            play_sound: Some(Box::new(|_ctx, ev| sound::play(ev))),
            spinner_elapsed: Duration::ZERO,
            spinner_sampled_at: None,
            spinner_active: false,
            run_cancel: None,
            quitting: false,
            window_title_set: false,
            set_window_title: None,
            banner: cfg.banner.clone(),
            disabled_commands,
            image_support: render_images,
            send_mode: SendMode::parse(&uc.busy_send_mode),
            settings: None,
            hide_banner: cfg.show_banner == Some(false),
            post: None,
            ev,
        }
    }

    /// Minimal headless `Model` for unit tests (`bareModel` in `update_test.go`).
    #[cfg(test)]
    pub(crate) fn bare(width: usize) -> Self {
        let mut ev = EventState::new("", "", "");
        ev.app_name = DEFAULT_APP_NAME.to_string();
        Self {
            program_status_reporter: None,
            program_status_probe: false,
            program_status_supported: false,
            program_status_unsupported: false,
            program_status_writer: None,
            app: None,
            term: None,
            r: Renderer::new(Box::new(std::io::sink()), width, 24),
            width,
            height: 24,
            markdown: None,
            play_sound: None,
            spinner_elapsed: Duration::ZERO,
            spinner_sampled_at: None,
            spinner_active: false,
            run_cancel: None,
            quitting: false,
            window_title_set: false,
            set_window_title: None,
            banner: None,
            disabled_commands: HashSet::new(),
            image_support: false,
            send_mode: SendMode::Steer,
            settings: None,
            hide_banner: false,
            post: None,
            ev,
        }
    }

    pub(crate) fn apply_session_title(&mut self, title: &str) {
        let trimmed = title.trim();
        self.ev.session_state.set_session_title(trimmed);
        if trimmed.is_empty() && !self.window_title_set {
            return;
        }
        let window_title = format_window_title(&self.ev.app_name, trimmed);
        if self.window_title_set && window_title == self.ev.last_window_title {
            return;
        }
        self.window_title_set = true;
        self.ev.last_window_title = window_title.clone();
        if let Some(cb) = self.set_window_title.as_mut() {
            cb(&window_title);
            return;
        }
        if let Some(term) = self.term.as_mut() {
            term.set_window_title(&window_title);
        }
    }

    pub(crate) fn resize(&mut self, width: usize, height: usize) {
        if width == self.width && height == self.height {
            return;
        }
        self.width = width;
        self.height = height;
        self.r.set_size(width, height);
        self.render();
    }

    /// Assembles the full frame and reconciles it with the terminal (`render`).
    pub(crate) fn render(&mut self) {
        self.sample_spinner(Instant::now());
        let (lines, cursor_line, cursor_col) = self.build_lines();
        let blocks: Vec<i64> = self
            .ev
            .screen
            .transcript
            .row_blocks()
            .iter()
            .map(|&b| b as i64)
            .collect();
        self.r.set_row_blocks(blocks);
        let live_tools = self.ev.screen.transcript.live_tool_rows();
        self.r
            .frame_live(lines, cursor_line, cursor_col, Some(live_tools));
    }

    /// Accumulates animation time only while the busy UI is visible (`sampleSpinner`).
    pub(crate) fn sample_spinner(&mut self, now: Instant) {
        if self.spinner_active {
            if let Some(prev) = self.spinner_sampled_at {
                self.spinner_elapsed += now.saturating_duration_since(prev);
            }
        }
        self.spinner_sampled_at = Some(now);
        self.spinner_active = self.ev.busy || self.ev.screen.transcript.tool_count() > 0;
    }

    /// Gives the current transcript its own markdown transform worker (`startMarkdown`).
    pub(crate) fn start_markdown(&mut self) {
        if let Some(prev) = self.markdown.take() {
            prev.stop();
        }
        let display = MarkdownDisplay::new(Vec::new());
        display.start();
        self.ev
            .screen
            .transcript
            .set_markdown_display(Some(Arc::clone(&display)));
        self.markdown = Some(display);
    }

    /// Repaints the current state, then erases the input box and footer (`renderFinal`).
    pub(crate) fn render_final(&mut self) {
        self.ev.screen.transcript.flush_pending();
        self.ev.screen.transcript.settle_markdown();
        self.render();
        let state = Some(self.ev.session_state.clone() as Arc<dyn ruagent_tui::service::SessionStateReader>);
        let lines = self.ev.screen.transcript.lines(
            self.width,
            self.spinner_elapsed,
            self.ev.busy,
            state,
            &self.ev.pending_users,
        );
        self.r.erase_below(lines.len());
    }

    pub(crate) fn commit_welcome(&mut self) {
        let hide_banner = self.hide_banner;
        let custom_banner = self.banner.clone();
        self.ev.screen.transcript.add_block(move |_w| {
            let banner = if hide_banner {
                Vec::new()
            } else {
                render_banner(custom_banner.as_deref())
            };
            let mut lines = Vec::with_capacity(BANNER_TOP_PADDING + banner.len() + 2);
            for _ in 0..BANNER_TOP_PADDING {
                lines.push(String::new());
            }
            let left_pad = " ".repeat(BANNER_LEFT_PADDING);
            for l in banner {
                lines.push(format!("{left_pad}{l}"));
            }
            lines.push(String::new());
            lines.push(
                st_muted().render(&format!(
                    "{left_pad}Type a message, press / for commands, Ctrl+C to quit."
                )),
            );
            lines
        });
    }

    /// Dispatches a `LeanEvent` into `EventState::handle_lean_event` and executes
    /// any deferred controller callbacks (`handleEvent`).
    pub(crate) fn handle_event(&mut self, ctx: &Context, ev: LeanEvent) {
        let mut next_run: Option<(String, bool)> = None;
        let mut need_refresh_commands = false;
        let mut side_done: Option<SideQueryDone> = None;
        let mut send_msg: Option<(String, bool, bool)> = None;
        let mut quit_requested = false;
        let mut auth_notices: Vec<&'static str> = Vec::new();
        let mut sounds: Vec<sound::Event> = Vec::new();
        let mut new_window_title: Option<String> = None;

        let app_for_op = self.app.clone();
        let app_for_exit = self.app.clone();
        let is_current_op = |_ev: &Event| -> bool {
            // `App::subscribe_reliable` already filters via `prepare_generation`;
            // keep the hook point for parity with Go's `IsCurrentOperation`.
            let _ = &app_for_op;
            true
        };
        let should_exit = || -> bool {
            app_for_exit
                .as_ref()
                .is_some_and(|a| a.exit_after_first_response())
        };

        {
            let mut set_title_cb = |title: &str| {
                new_window_title = Some(title.to_string());
            };
            let mut play_sound_cb = |ev: sound::Event| {
                sounds.push(ev);
            };
            let mut refresh_cb = || {
                need_refresh_commands = true;
            };
            let mut start_run_cb = |content: &str, recall: bool| {
                next_run = Some((content.to_string(), recall));
            };
            let mut quit_cb = || {
                quit_requested = true;
            };
            let mut side_cb = |done: SideQueryDone| {
                side_done = Some(done);
            };
            let mut send_cb = |content: String, recall: bool, bypass_queue: bool| {
                send_msg = Some((content, recall, bypass_queue));
            };
            let mut auth_cb = |text: &str| -> bool {
                let trimmed = text.trim();
                if !trimmed.starts_with('/') {
                    return false;
                }
                match split_command(trimmed).0 {
                    "login" => {
                        auth_notices.push("/login is not available in lean mode. Use `docker agent setup` or run without --lean.");
                        true
                    }
                    "logout" => {
                        auth_notices.push("/logout is not available in lean mode. Run without --lean to sign out interactively.");
                        true
                    }
                    _ => false,
                }
            };

            let mut hooks = EventHooks {
                set_window_title: &mut set_title_cb,
                play_sound: self.play_sound.as_ref().map(|_| &mut play_sound_cb as &mut dyn FnMut(sound::Event)),
                refresh_commands: &mut refresh_cb,
                start_run: &mut start_run_cb,
                quit: &mut quit_cb,
                handle_side_query_done: &mut side_cb,
                handle_send_msg: &mut send_cb,
                handle_unsupported_auth_slash: &mut auth_cb,
                is_current_operation: Some(&is_current_op),
                should_exit_after_first_response: &should_exit,
            };
            self.ev.handle_lean_event(ctx, ev, &mut hooks);
        }

        for msg in auth_notices {
            self.add_notice("", msg, st_muted());
        }
        if let Some(title) = new_window_title {
            self.window_title_set = true;
            if let Some(cb) = self.set_window_title.as_mut() {
                cb(&title);
            } else if let Some(term) = self.term.as_mut() {
                term.set_window_title(&title);
            }
        }
        if let Some(play) = self.play_sound.as_ref() {
            for s in sounds {
                play(ctx, s);
            }
        }
        if let Some(done) = side_done {
            self.handle_side_query_done(done);
        }
        if let Some((content, _recall, bypass_queue)) = send_msg {
            if bypass_queue {
                self.submit(
                    ctx,
                    &content,
                    crate::update::SubmitOptions {
                        from_editor: false,
                        busy_mode: crate::update::BusySubmitMode::Steer,
                    },
                );
            } else {
                self.submit_follow_up(ctx, &content);
            }
        }
        if let Some((content, _recall)) = next_run {
            self.start_run(ctx, &content, &[]);
        }
        if need_refresh_commands {
            self.refresh_commands(ctx);
        }
        if quit_requested {
            self.quit();
        }
    }

    pub(crate) fn handle_elicitation_key_via_queue(&mut self, ctx: &Context, k: &Key) {
        let mut interrupted = false;
        let mut notices: Vec<(String, String, ruagent_tui::lipgloss::Style)> = Vec::new();
        let app_ref: Option<&dyn crate::elicitation::ElicitationResponder> =
            self.app.as_ref().map(|a| a.as_ref() as &dyn crate::elicitation::ElicitationResponder);
        let busy = self.ev.busy;
        self.ev.elicitations.handle_key(
            ctx,
            k,
            &mut self.ev.screen,
            &mut self.ev.status_session,
            busy,
            app_ref,
            || {
                interrupted = true;
            },
            |prefix, text, style| {
                notices.push((prefix.to_string(), text.to_string(), style));
            },
            &default_open_browser,
        );
        for (p, t, s) in notices {
            self.add_notice(&p, &t, s);
        }
        if interrupted {
            self.handle_interrupt();
        }
    }
}

/// Formats the terminal window title (`formatWindowTitle`).
pub fn format_window_title(app_name: &str, session_title: &str) -> String {
    let app_name = if app_name.is_empty() {
        DEFAULT_APP_NAME
    } else {
        app_name
    };
    let title = session_title.trim();
    if title.is_empty() {
        app_name.to_string()
    } else {
        format!("{app_name}: {title}")
    }
}

struct ReadResult {
    data: Vec<u8>,
    eof_or_err: bool,
}

/// Reads raw bytes from `reader`, feeds `InputParser`, and emits `Key`s until
/// `done` is cancelled or `reader` closes (`readKeys`).
pub(crate) fn read_keys(
    mut reader: Box<dyn Read + Send>,
    cancel_fn: Option<CancelFn>,
    keys: mpsc::Sender<Key>,
    done: CancellationToken,
) {
    let (reads_tx, reads_rx) = std_mpsc::channel::<ReadResult>();
    let done_for_thread = done.clone();

    let reader_handle = std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => {
                    let _ = reads_tx.send(ReadResult {
                        data: Vec::new(),
                        eof_or_err: true,
                    });
                    return;
                }
                Ok(n) => {
                    if reads_tx
                        .send(ReadResult {
                            data: buf[..n].to_vec(),
                            eof_or_err: false,
                        })
                        .is_err()
                        || done_for_thread.is_cancelled()
                    {
                        return;
                    }
                }
                Err(_) => {
                    let _ = reads_tx.send(ReadResult {
                        data: Vec::new(),
                        eof_or_err: true,
                    });
                    return;
                }
            }
        }
    });

    let mut parser = InputParser::new();
    let mut deadline: Option<Instant> = None;

    let send_keys = |events: Vec<Key>| -> bool {
        for key in events {
            let mut pending = Some(key);
            while let Some(k) = pending.take() {
                if done.is_cancelled() {
                    return false;
                }
                match keys.try_send(k) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(k)) => {
                        pending = Some(k);
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => return false,
                }
            }
        }
        true
    };

    loop {
        if done.is_cancelled() {
            break;
        }

        let wait_timeout = match deadline {
            Some(dl) => dl.saturating_duration_since(Instant::now()),
            None => Duration::from_millis(20),
        };

        match reads_rx.recv_timeout(wait_timeout) {
            Ok(result) => {
                if !send_keys(parser.feed(&result.data)) {
                    break;
                }
                if result.eof_or_err {
                    let _ = send_keys(parser.expire());
                    break;
                }
                if parser.waiting() {
                    deadline = Some(Instant::now() + Duration::from_millis(30));
                } else {
                    deadline = None;
                }
            }
            Err(std_mpsc::RecvTimeoutError::Timeout) => {
                if let Some(dl) = deadline {
                    if Instant::now() >= dl {
                        if !send_keys(parser.expire()) {
                            break;
                        }
                        deadline = None;
                    }
                }
            }
            Err(std_mpsc::RecvTimeoutError::Disconnected) => {
                let _ = send_keys(parser.expire());
                break;
            }
        }
    }

    if !reader_handle.is_finished() {
        if let Some(cancel) = cancel_fn {
            if cancel() {
                let _ = reader_handle.join();
            }
        }
    }
}

struct RestoreTerminalGuard {
    term: Option<Terminal>,
    program_status_reporter: Option<Arc<Mutex<Option<Reporter>>>>,
}

impl Drop for RestoreTerminalGuard {
    fn drop(&mut self) {
        if let Some(mut term) = self.term.take() {
            term.restore();
        }
        if let Some(rep_arc) = self.program_status_reporter.take() {
            if let Ok(mut guard) = rep_arc.lock() {
                if let Some(mut rep) = guard.take() {
                    let seq = rep.finish();
                    if !seq.is_empty() {
                        let mut out = std::io::stdout();
                        let _ = out.write_all(seq.as_bytes());
                        let _ = out.flush();
                    }
                }
            }
        }
    }
}

/// Drives the lean TUI until the user exits (`Run`).
pub async fn run(ctx: &Context, mut cfg: Config) -> Result<()> {
    let stdin_file = File::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    let stdout_file = File::from(std::io::stdout().as_fd().try_clone_to_owned()?);
    let renderer_out = File::from(std::io::stdout().as_fd().try_clone_to_owned()?);

    let term = Terminal::new(stdin_file, stdout_file)?;

    if cfg.history.is_none() {
        let mut h = History::new("")?;
        match h.load() {
            Ok(()) => cfg.history = Some(h),
            Err(err) => {
                tracing::warn!(error = %err, "Failed to initialize command history");
            }
        }
    }

    let loop_ctx = ctx.child();
    let mut m = Model::new(term, Box::new(renderer_out), &mut cfg);
    m.start_markdown();

    let shared_finish_reporter: Arc<Mutex<Option<Reporter>>> = Arc::new(Mutex::new(None));
    if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        m.program_status_reporter = Some(Reporter::new());
        m.ev.program_status = true;
        m.program_status_writer = Some(Box::new(std::io::stdout()));
        m.program_status_probe = true;
        let mut out = std::io::stdout();
        let _ = out.write_all(b"\x1b]7501;?\x1b\\");
        let _ = out.flush();
    }

    let branch_watcher = gitbranch::watch(&cfg.working_dir)?;
    let branch_changes = branch_watcher.changes();
    m.ev.status.branch = branch_watcher.current();
    m.commit_welcome();
    m.load_initial_session_transcript();
    let initial_title = m.ev.session_state.session_title();
    m.apply_session_title(&initial_title);
    m.refresh_commands(&loop_ctx);

    let (keys_tx, mut keys_rx) = mpsc::channel::<Key>(64);
    let (events_tx, mut events_rx) = mpsc::channel::<LeanEvent>(256);
    let done = CancellationToken::new();

    let stdin_reader = Box::new(File::from(std::io::stdin().as_fd().try_clone_to_owned()?));
    let keys_done = done.clone();
    let keys_handle = std::thread::Builder::new()
        .name("leantui-read-keys".into())
        .spawn(move || read_keys(stdin_reader, None, keys_tx, keys_done))?;

    let post_tx = events_tx.clone();
    let post_done = done.clone();
    let post_gen = Arc::clone(&m.ev.event_generation);
    m.post = Some(Arc::new(move |side_done| {
        if post_done.is_cancelled() {
            return;
        }
        let _ = post_tx.try_send(LeanEvent {
            generation: post_gen.load(Ordering::SeqCst),
            inner: LeanEventInner::SideQueryDone(side_done),
            valid: None,
        });
    }));

    let app = cfg.app.clone();
    let (ready_tx, ready_rx) = std_mpsc::channel::<()>();
    let sub_ctx = loop_ctx.clone();
    let sub_app = Arc::clone(&app);
    let sub_events_tx = events_tx.clone();
    let sub_gen = Arc::clone(&m.ev.event_generation);
    let sub_app_for_gen = Arc::clone(&app);
    std::thread::Builder::new()
        .name("leantui-subscribe".into())
        .spawn(move || {
            let opts = SubscribeOptions {
                prepare: None,
                prepare_generation: Some(Arc::new(move |ev, gen| {
                    if sub_app_for_gen.is_event_generation(gen) {
                        Some(ev)
                    } else {
                        None
                    }
                })),
                registered: Some(Arc::new(move || {
                    let _ = ready_tx.send(());
                })),
            };
            sub_app.subscribe_reliable(
                &sub_ctx,
                move |ev| {
                    let _ = sub_events_tx.blocking_send(LeanEvent {
                        generation: sub_gen.load(Ordering::SeqCst),
                        inner: LeanEventInner::Runtime(Box::new(ev)),
                        valid: None,
                    });
                },
                opts,
            );
        })?;
    let _ = ready_rx.recv();
    app.start(&loop_ctx);

    m.dispatch_startup_messages(
        &loop_ctx,
        cfg.first_message.as_deref(),
        &cfg.first_message_attachment,
        &cfg.queued_messages,
    );

    let mut animation_ticker = tokio::time::interval(CHAT_SPINNER_FRAME_DURATION);
    animation_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut resize_ticker = tokio::time::interval(Duration::from_millis(250));
    resize_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let probe_sleep = tokio::time::sleep(Duration::from_millis(200));
    tokio::pin!(probe_sleep);
    let mut probe_active = true;

    m.publish_program_status();
    m.render();

    let mut guard = RestoreTerminalGuard {
        term: None,
        program_status_reporter: Some(Arc::clone(&shared_finish_reporter)),
    };

    while !m.quitting {
        tokio::select! {
            _ = loop_ctx.cancel.cancelled() => {
                m.quitting = true;
            }
            _ = &mut probe_sleep, if probe_active => {
                probe_active = false;
                m.program_status_probe = false;
                m.program_status_unsupported = m.program_status_reporter.is_some() && !m.program_status_supported;
            }
            maybe_key = keys_rx.recv() => {
                let Some(k) = maybe_key else {
                    m.quitting = true;
                    continue;
                };
                if k.typ == KeyType::ProgramStatus {
                    if m.program_status_probe {
                        m.program_status_probe = false;
                        m.program_status_supported = true;
                        m.publish_program_status();
                    }
                    continue;
                }
                m.ev.status_session.acknowledge();
                m.handle_key(&loop_ctx, k);
                m.publish_program_status();
                m.render();
            }
            maybe_ev = events_rx.recv() => {
                let Some(ev) = maybe_ev else {
                    continue;
                };
                m.handle_event(&loop_ctx, ev);
                m.publish_program_status();
                m.render();
            }
            _ = resize_ticker.tick() => {
                if let Some(term) = m.term.as_ref() {
                    let (w, h) = term.size();
                    m.resize(w, h);
                }
                if let Ok(branch) = branch_changes.try_recv() {
                    m.ev.status.branch = branch;
                    m.render();
                }
            }
            _ = animation_ticker.tick() => {
                if m.ev.busy || m.ev.screen.transcript.tool_count() > 0 {
                    m.render();
                }
            }
        }
    }

    done.cancel();
    loop_ctx.cancel.cancel();
    m.render_final();
    guard.term = m.term.take();
    if let Ok(mut rep_slot) = shared_finish_reporter.lock() {
        *rep_slot = m.program_status_reporter.take();
    }
    drop(guard);
    let _ = keys_handle.join();
    if let Some(cleanup) = cfg.cleanup {
        cleanup();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_tui::ansi::strip as strip_ansi;
    use ruagent_tui::animation::CHAT;

    #[test]
    fn format_window_title_cases() {
        assert_eq!(format_window_title("", ""), "docker agent");
        assert_eq!(format_window_title("my-app", ""), "my-app");
        assert_eq!(
            format_window_title("my-app", "  Fix bug  "),
            "my-app: Fix bug"
        );
    }

    // --- readkeys_test.go (3/3) ---

    struct BlockedKeyReader {
        entered: Arc<std_mpsc::Sender<()>>,
        release: Arc<(Mutex<bool>, std::sync::Condvar)>,
        finished: Arc<Mutex<bool>>,
    }

    impl Read for BlockedKeyReader {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            let _ = self.entered.send(());
            let (lock, cv) = &*self.release;
            let mut released = lock.lock().unwrap();
            while !*released {
                released = cv.wait(released).unwrap();
            }
            *self.finished.lock().unwrap() = true;
            Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "canceled",
            ))
        }
    }

    // TestReadKeysJoinsCanceledReader
    #[test]
    fn read_keys_joins_canceled_reader() {
        let (entered_tx, entered_rx) = std_mpsc::channel();
        let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let finished = Arc::new(Mutex::new(false));
        let reader = Box::new(BlockedKeyReader {
            entered: Arc::new(entered_tx),
            release: Arc::clone(&release),
            finished: Arc::clone(&finished),
        });
        let cancel_fn: CancelFn = Arc::new(move || {
            let (lock, cv) = &*release;
            *lock.lock().unwrap() = true;
            cv.notify_all();
            true
        });

        let (keys_tx, _keys_rx) = mpsc::channel(1);
        let done = CancellationToken::new();
        let done_clone = done.clone();
        let handle = std::thread::spawn(move || read_keys(reader, Some(cancel_fn), keys_tx, done_clone));

        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        done.cancel();
        handle.join().unwrap();
        assert!(*finished.lock().unwrap());
    }

    // TestReadKeysCancellationWithBlockedOutput
    #[test]
    fn read_keys_cancellation_with_blocked_output() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        let (keys_tx, _keys_rx) = mpsc::channel(1);
        // Pre-fill capacity=1 so the next send would block.
        keys_tx
            .try_send(Key {
                typ: KeyType::Rune,
                runes: vec!['a'],
            })
            .unwrap();

        let done = CancellationToken::new();
        let done_clone = done.clone();
        let handle =
            std::thread::spawn(move || read_keys(Box::new(reader), None, keys_tx, done_clone));

        writer.write_all(b"x").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        done.cancel();
        handle.join().unwrap();
    }

    // TestReadKeysClosedReader
    #[test]
    fn read_keys_closed_reader() {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(writer);
        let (keys_tx, mut keys_rx) = mpsc::channel(4);
        let done = CancellationToken::new();
        read_keys(Box::new(reader), None, keys_tx, done);
        assert!(keys_rx.try_recv().is_err());
    }

    // --- program_status_test.go: TestReadKeysEscapeTimeoutAndRecovery ---
    #[test]
    fn read_keys_escape_timeout_and_recovery() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        let (keys_tx, mut keys_rx) = mpsc::channel(8);
        let done = CancellationToken::new();
        let done_clone = done.clone();
        let handle =
            std::thread::spawn(move || read_keys(Box::new(reader), None, keys_tx, done_clone));

        writer.write_all(b"\x1b[").unwrap();
        std::thread::sleep(Duration::from_millis(10));
        writer.write_all(&[3]).unwrap();
        let k1 = keys_rx.blocking_recv().unwrap();
        assert_eq!(k1.typ, KeyType::CtrlC);

        writer.write_all(b"\x1b[").unwrap();
        std::thread::sleep(Duration::from_millis(60));
        writer.write_all(b"h").unwrap();
        let k2 = keys_rx.blocking_recv().unwrap();
        // Either the expired lone Esc comes first or 'h' follows; verify 'h' is delivered.
        let got_h = if k2.typ == KeyType::Rune && k2.runes == vec!['h'] {
            true
        } else {
            let k3 = keys_rx.blocking_recv().unwrap();
            k3.typ == KeyType::Rune && k3.runes == vec!['h']
        };
        assert!(got_h);

        done.cancel();
        drop(writer);
        handle.join().unwrap();
    }

    // --- resize_test.go (1/1 with 4 subcases) ---
    #[derive(Clone, Default)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);
    impl SharedBuf {
        fn take(&self) -> String {
            let mut g = self.0.lock().unwrap();
            let s = String::from_utf8_lossy(&g).into_owned();
            g.clear();
            s
        }
    }
    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    // TestResize
    #[test]
    fn resize_cases() {
        for (name, width, height) in [
            ("width only", 40usize, 24usize),
            ("height only", 80, 8),
            ("grow", 120, 40),
            ("shrink", 30, 6),
        ] {
            let mut m = Model::bare(24);
            let output = SharedBuf::default();
            m.r = Renderer::new(Box::new(output.clone()), m.width, m.height);
            let text = "resize this paragraph without losing content ".repeat(12);
            m.ev.screen.transcript.append_assistant(&text);
            m.ev.screen.editor.set_text("keep this draft");
            m.render();
            output.take();

            m.resize(m.width, m.height);
            assert!(
                output.take().is_empty(),
                "{name}: unchanged polling must not render"
            );
            m.render();
            assert!(
                !output.take().contains("\x1b[2J"),
                "{name}: unchanged size must not invalidate the next frame"
            );

            m.resize(width, height);
            assert_eq!(m.width, width, "{name}");
            assert_eq!(m.height, height, "{name}");
            assert!(
                output.take().contains("\x1b[2J"),
                "{name}: changed dimensions must repaint"
            );
            let (lines, _, _) = m.build_lines();
            assert_eq!(m.r.viewport_top(), lines.len().saturating_sub(height), "{name}");
            assert!(!lines.is_empty(), "{name}");
            for line in &lines {
                assert!(
                    crate::ui::text::display_width(line) <= width,
                    "{name}: line width exceeds {width}"
                );
            }

            m.resize(80, 24);
            assert_eq!(m.ev.screen.editor.text(), "keep this draft", "{name}");
            let state = Some(m.ev.session_state.clone() as Arc<dyn ruagent_tui::service::SessionStateReader>);
            let transcript_str = strip_ansi(
                &m.ev
                    .screen
                    .transcript
                    .lines(80, Duration::ZERO, false, state, &[])
                    .join("\n"),
            );
            assert!(transcript_str.contains("resize this paragraph"), "{name}");
            output.take();
            m.resize(80, 24);
            assert!(
                output.take().is_empty(),
                "{name}: repeated size must not render"
            );
        }
    }

    // --- animation_test.go (1/1) ---
    // TestSpinnerSamplesActiveElapsedTime
    #[test]
    fn spinner_samples_active_elapsed_time() {
        for gaps in [
            vec![Duration::from_millis(30), Duration::from_millis(195)],
            vec![Duration::from_millis(225)],
        ] {
            let mut m = Model::bare(80);
            m.ev.busy = true;
            let mut now = Instant::now();
            m.sample_spinner(now);
            for gap in gaps {
                now += gap;
                m.sample_spinner(now);
            }
            assert_eq!(CHAT.frame_index_at(m.spinner_elapsed), 2);
            m.ev.busy = false;
            m.sample_spinner(now);
            now += Duration::from_secs(3600);
            m.ev.busy = true;
            m.sample_spinner(now);
            assert_eq!(m.spinner_elapsed, Duration::from_millis(225));
            m.sample_spinner(now + Duration::from_millis(80));
            assert_eq!(CHAT.frame_index_at(m.spinner_elapsed), 3);
        }
    }
}
