//! Port of `docker-agent/pkg/leantui/leantui.go` (`Config`, `Run`, `Model`).

use std::collections::HashSet;
use std::io::Write;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use ruagent_app::app::App;
use ruagent_core::context::Context;
use ruagent_platform::userconfig;
use ruagent_runtime::runtime::event::Event;
use ruagent_support::gitbranch;
use ruagent_support::programstatus::{Reporter, Session as StatusSession, SessionEvent};
use ruagent_support::sound;
use ruagent_tui::service::SessionState;
use ruagent_tui::streamcontent::{Streams, Tracker};

use crate::banner::{render_banner, BANNER_LEFT_PADDING, BANNER_TOP_PADDING};
use crate::settings::{LeanSettings, SendMode};
use crate::shims::history::History;
use crate::shims::markdowntransform::Display as MarkdownDisplay;
use crate::ui::renderer::Renderer;
use crate::ui::screen::Screen;
use crate::ui::status::StatusModel;
use crate::ui::style::st_muted;
use crate::ui::terminal::Terminal;
use crate::ui::transcript::PendingUserMessage;
use crate::ui::usage::UsageTracker;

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

/// Event envelope carrying a generation token and validity check (`leanEvent`).
#[allow(dead_code)]
pub(crate) struct LeanEvent {
    pub generation: u64,
    pub inner: Event,
    pub valid: Option<Box<dyn Fn() -> bool + Send>>,
}

pub(crate) type SoundHook = Box<dyn Fn(&Context, sound::Event) + Send>;
pub(crate) type WindowTitleHook = Box<dyn FnMut(&str)>;
pub(crate) type PostHook = Arc<dyn Fn(crate::side_query::SideQueryDone) + Send + Sync>;

/// Controller state machine (`model` in `leantui.go`).
#[allow(dead_code)]
pub(crate) struct Model {
    pub(crate) program_status: Option<Reporter>,
    pub(crate) program_status_probe: bool,
    pub(crate) program_status_supported: bool,
    pub(crate) program_status_unsupported: bool,
    pub(crate) program_status_writer: Option<Box<dyn Write + Send>>,
    pub(crate) status_session: StatusSession,
    pub(crate) confirmation_event: Option<SessionEvent>,
    pub(crate) elicitations: Vec<Event>,
    pub(crate) event_generation: AtomicU64,
    pub(crate) app: Option<Arc<App>>,
    pub(crate) term: Option<Terminal>,
    pub(crate) r: Renderer,

    pub(crate) width: usize,
    pub(crate) height: usize,

    pub(crate) screen: Screen,
    pub(crate) markdown: Option<Arc<MarkdownDisplay>>,

    pub(crate) status: StatusModel,
    pub(crate) session_state: Option<Arc<SessionState>>,
    pub(crate) usage: UsageTracker,

    pub(crate) content_identity: Tracker,
    pub(crate) session_streams: Streams,
    pub(crate) stream_depth: usize,
    pub(crate) stream_start_time: Option<Instant>,
    pub(crate) play_sound: Option<SoundHook>,
    pub(crate) busy: bool,
    pub(crate) spinner_elapsed: Duration,
    pub(crate) spinner_sampled_at: Option<Instant>,
    pub(crate) spinner_active: bool,
    pub(crate) run_cancel: Option<Context>,
    pub(crate) cancel_marker_pending: bool,
    pub(crate) queue: Vec<PendingUserMessage>,
    pub(crate) pending_users: Vec<PendingUserMessage>,
    pub(crate) ignored_users: Vec<String>,

    pub(crate) quitting: bool,
    pub(crate) app_name: String,
    pub(crate) window_title_set: bool,
    pub(crate) last_window_title: String,
    pub(crate) set_window_title: Option<WindowTitleHook>,
    pub(crate) banner: Option<Vec<String>>,
    pub(crate) disabled_commands: HashSet<String>,
    pub(crate) render_images: bool,
    pub(crate) image_support: bool,
    pub(crate) send_mode: SendMode,
    pub(crate) settings: Option<LeanSettings>,
    /// Drops the ASCII-art welcome banner; `false` keeps it.
    pub(crate) hide_banner: bool,
    /// Delivers an internal event from a background task to the main loop.
    pub(crate) post: Option<PostHook>,
}

impl Model {
    /// Constructs a `Model` wired to `term` and `cfg` (`newModel`).
    #[allow(dead_code)]
    pub(crate) fn new(term: Terminal, cfg: &mut Config) -> Self {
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
        let session_state = {
            let guard = sess.read().expect("session lock poisoned");
            Arc::new(SessionState::new(Some(&*guard)))
        };

        let render_images = cfg.render_images.unwrap_or(true);
        let branch = gitbranch::current(&cfg.working_dir);
        let mut screen = Screen::new(&cfg.working_dir, &branch, "", cfg.history.take());
        let uc = userconfig::get();
        screen
            .transcript
            .set_full_file_preview(uc.lean_full_file_preview);

        Self {
            program_status: None,
            program_status_probe: false,
            program_status_supported: false,
            program_status_unsupported: false,
            program_status_writer: None,
            status_session: StatusSession::new(),
            confirmation_event: None,
            elicitations: Vec::new(),
            event_generation: AtomicU64::new(0),
            app: Some(Arc::clone(&cfg.app)),
            term: Some(term),
            r: Renderer::new(Box::new(std::io::sink()), w, h),
            width: w,
            height: h,
            screen,
            markdown: None,
            status: StatusModel {
                working_dir: cfg.working_dir.clone(),
                branch,
                ..Default::default()
            },
            session_state: Some(session_state),
            usage: UsageTracker::new(),
            content_identity: Tracker::default(),
            session_streams: Streams::default(),
            stream_depth: 0,
            stream_start_time: None,
            play_sound: Some(Box::new(|_ctx, ev| sound::play(ev))),
            busy: false,
            spinner_elapsed: Duration::ZERO,
            spinner_sampled_at: None,
            spinner_active: false,
            run_cancel: None,
            cancel_marker_pending: false,
            queue: Vec::new(),
            pending_users: Vec::new(),
            ignored_users: Vec::new(),
            quitting: false,
            app_name,
            window_title_set: false,
            last_window_title: String::new(),
            set_window_title: None,
            banner: cfg.banner.clone(),
            disabled_commands,
            render_images,
            image_support: render_images,
            send_mode: SendMode::parse(&uc.busy_send_mode),
            settings: None,
            hide_banner: cfg.show_banner == Some(false),
            post: None,
        }
    }

    /// Minimal headless `Model` for unit tests (`bareModel` in `update_test.go`).
    #[cfg(test)]
    pub(crate) fn bare(width: usize) -> Self {
        Self {
            program_status: None,
            program_status_probe: false,
            program_status_supported: false,
            program_status_unsupported: false,
            program_status_writer: None,
            status_session: StatusSession::new(),
            confirmation_event: None,
            elicitations: Vec::new(),
            event_generation: AtomicU64::new(0),
            app: None,
            term: None,
            r: Renderer::new(Box::new(std::io::sink()), width, 24),
            width,
            height: 24,
            screen: Screen::new("", "", "", None),
            markdown: None,
            status: StatusModel::default(),
            session_state: Some(Arc::new(SessionState::new(None))),
            usage: UsageTracker::new(),
            content_identity: Tracker::default(),
            session_streams: Streams::default(),
            stream_depth: 0,
            stream_start_time: None,
            play_sound: None,
            busy: false,
            spinner_elapsed: Duration::ZERO,
            spinner_sampled_at: None,
            spinner_active: false,
            run_cancel: None,
            cancel_marker_pending: false,
            queue: Vec::new(),
            pending_users: Vec::new(),
            ignored_users: Vec::new(),
            quitting: false,
            app_name: DEFAULT_APP_NAME.to_string(),
            window_title_set: false,
            last_window_title: String::new(),
            set_window_title: None,
            banner: None,
            disabled_commands: HashSet::new(),
            render_images: false,
            image_support: false,
            send_mode: SendMode::Steer,
            settings: None,
            hide_banner: false,
            post: None,
        }
    }

    pub(crate) fn apply_session_title(&mut self, title: &str) {
        let trimmed = title.trim();
        if let Some(state) = self.session_state.as_ref() {
            state.set_session_title(trimmed);
        }
        if trimmed.is_empty() && !self.window_title_set {
            return;
        }
        let window_title = format_window_title(&self.app_name, trimmed);
        if self.window_title_set && window_title == self.last_window_title {
            return;
        }
        self.window_title_set = true;
        self.last_window_title = window_title.clone();
        if let Some(cb) = self.set_window_title.as_mut() {
            cb(&window_title);
            return;
        }
        if let Some(term) = self.term.as_mut() {
            term.set_window_title(&window_title);
        }
    }

    #[allow(dead_code)]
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
            .screen
            .transcript
            .row_blocks()
            .iter()
            .map(|&b| b as i64)
            .collect();
        self.r.set_row_blocks(blocks);
        let live_tools = self.screen.transcript.live_tool_rows();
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
        self.spinner_active = self.busy || self.screen.transcript.tool_count() > 0;
    }

    /// Gives the current transcript its own markdown transform worker (`startMarkdown`).
    pub(crate) fn start_markdown(&mut self) {
        if let Some(prev) = self.markdown.take() {
            prev.stop();
        }
        let display = MarkdownDisplay::new(Vec::new());
        display.start();
        self.screen
            .transcript
            .set_markdown_display(Some(Arc::clone(&display)));
        self.markdown = Some(display);
    }

    /// Repaints the current state, then erases the input box and footer (`renderFinal`).
    #[allow(dead_code)]
    pub(crate) fn render_final(&mut self) {
        self.screen.transcript.flush_pending();
        self.screen.transcript.settle_markdown();
        self.render();
        let state = self
            .session_state
            .clone()
            .map(|s| s as Arc<dyn ruagent_tui::service::SessionStateReader>);
        let lines = self.screen.transcript.lines(
            self.width,
            self.spinner_elapsed,
            self.busy,
            state,
            &self.pending_users,
        );
        self.r.erase_below(lines.len());
    }

    #[allow(dead_code)]
    pub(crate) fn commit_welcome(&mut self) {
        let hide_banner = self.hide_banner;
        let custom_banner = self.banner.clone();
        self.screen.transcript.add_block(move |_w| {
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

/// Drives the lean TUI until the user exits (`Run`).
///
/// The full `select` event loop awaits `events.rs` (`handle_event`) and
/// `elicitation.rs` (`handle_elicitation_key`) from `agy-ui`.
pub async fn run(_ctx: &Context, cfg: Config) -> Result<()> {
    if let Some(cleanup) = cfg.cleanup {
        cleanup();
    }
    anyhow::bail!("lean TUI event loop is waiting for events.rs and elicitation.rs")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_window_title_cases() {
        assert_eq!(format_window_title("", ""), "docker agent");
        assert_eq!(format_window_title("my-app", ""), "my-app");
        assert_eq!(
            format_window_title("my-app", "  Fix bug  "),
            "my-app: Fix bug"
        );
    }
}
