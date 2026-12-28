//! Port of `pkg/tui/components/toolcommon/base.go`.

use std::sync::{Arc, Mutex};

use crate::animation::Runtime;
use crate::ansi;
use crate::components::spinner::{Mode, Spinner};
use crate::core::layout::{Model, Sizeable};
use crate::lipgloss::Style;
use crate::service::SessionStateReader;
use crate::styles;
use crate::tea::{self, Cmd, Msg};
use crate::types::{Message, ToolStatus};

use super::common::render_tool;

/// Go's `Renderer`: a function that renders a tool call view. It
/// receives the message, spinner, session state reader, and available
/// width/height. Note: uses the [`SessionStateReader`] trait for
/// read-only access to session state.
///
/// Deviation: Go's bare func types become boxed closures because Rust
/// renderers commonly capture (see [`simple_renderer`]); widths are
/// `isize` to mirror Go's `int` (renderers compute negative intermediate
/// widths).
pub type Renderer =
    Arc<dyn Fn(&Message, &mut Spinner, &dyn SessionStateReader, isize, isize) -> String + Send + Sync>;

/// Go's `CollapsedRenderer`: a function that renders a simplified view
/// for collapsed reasoning blocks. Same shape as [`Renderer`].
pub type CollapsedRenderer =
    Arc<dyn Fn(&Message, &mut Spinner, &dyn SessionStateReader, isize, isize) -> String + Send + Sync>;

/// Go's `Base`: provides common boilerplate for tool components. It
/// handles spinner management, sizing, and delegates rendering to a
/// custom function.
///
/// Deviation: `message` is shared behind `Arc<Mutex<Message>>` — Go
/// callers mutate the message after construction and expect `Base` to
/// observe it (base_test.go's pointer-aliasing trick). Critical sections
/// are short and synchronous (deviation-24 SessionState precedent).
pub struct Base {
    message: Arc<Mutex<Message>>,
    spinner: Spinner,
    width: usize,
    height: usize,
    session_state: Arc<dyn SessionStateReader>, // read-only access to session state
    render: Renderer,
    collapsed_renderer: Option<CollapsedRenderer>,
    spinner_registered: bool, // tracks whether spinner is registered with coordinator
    last_rendered: String,
    last_rendered_height: usize,
    last_collapsed: String,
    last_collapsed_height: usize,
}

/// Go's `accentSpinnerDots`.
fn accent_spinner_dots() -> Style {
    styles::current().spinner_dots_accent_style.clone()
}

/// Go's `NewBase`: creates a new base tool component with the given
/// renderer. Accepts the session state reader for read-only access.
pub fn new_base(
    ar: Arc<Runtime>,
    message: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
    render: Renderer,
) -> Base {
    Base {
        message,
        spinner: Spinner::new_themed(ar, Mode::SpinnerOnly, accent_spinner_dots),
        width: 80,
        height: 1,
        session_state,
        render,
        collapsed_renderer: None,
        spinner_registered: false,
        last_rendered: String::new(),
        last_rendered_height: 0,
        last_collapsed: String::new(),
        last_collapsed_height: 0,
    }
}

/// Go's `NewBaseWithCollapsed`: creates a new base tool component with
/// both regular and collapsed renderers.
pub fn new_base_with_collapsed(
    ar: Arc<Runtime>,
    message: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
    render: Renderer,
    collapsed_render: CollapsedRenderer,
) -> Base {
    Base {
        message,
        spinner: Spinner::new_themed(ar, Mode::SpinnerOnly, accent_spinner_dots),
        width: 80,
        height: 1,
        session_state,
        render,
        collapsed_renderer: Some(collapsed_render),
        spinner_registered: false,
        last_rendered: String::new(),
        last_rendered_height: 0,
        last_collapsed: String::new(),
        last_collapsed_height: 0,
    }
}

impl Sizeable for Base {
    /// Go's `SetSize`.
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        if self.width != width || self.height != height {
            self.last_rendered = String::new();
            self.last_rendered_height = 0;
            self.last_collapsed = String::new();
            self.last_collapsed_height = 0;
        }
        self.width = width;
        self.height = height;
        Cmd::none()
    }
}

impl Model for Base {
    /// Go's `Init`.
    fn init(&mut self) -> Cmd {
        if self.is_spinner_active() {
            self.spinner_registered = true;
            return self.spinner.init();
        }
        Cmd::none()
    }

    /// Go's `Update`. Deviation: the Rust `Model::update` mutates in
    /// place and returns only the command (Go returns the model too).
    fn update(&mut self, msg: Msg) -> Cmd {
        let is_active = self.is_spinner_active();

        let init_cmd = if is_active && !self.spinner_registered {
            self.spinner_registered = true;
            self.spinner.init()
        } else if !is_active && self.spinner_registered {
            // Spinner became inactive - unregister from coordinator
            self.spinner_registered = false;
            self.spinner.stop();
            Cmd::none()
        } else {
            Cmd::none()
        };

        if is_active {
            let cmd = self.spinner.update(msg);
            if !init_cmd.is_none() {
                return tea::batch(vec![init_cmd, cmd]);
            }
            return cmd;
        }
        init_cmd
    }

    /// Go's `View`.
    fn view(&mut self) -> String {
        let renderer = Arc::clone(&self.render);
        self.render_with_cache(&renderer, false)
    }

    fn collapsed_view(&mut self) -> String {
        Base::collapsed_view(self)
    }

    fn expanded_view(&mut self) -> String {
        Base::expanded_view(self)
    }

    fn stop_animation(&mut self) {
        Base::stop_animation(self)
    }
}

impl Base {
    /// Runs `renderer`, applies the render-stability cache for pending
    /// tool calls, then appends the running-time footer.
    fn render_with_cache(&mut self, renderer: &Renderer, collapsed: bool) -> String {
        let rendered = {
            let msg = self.message.lock().unwrap();
            renderer(
                &msg,
                &mut self.spinner,
                &*self.session_state,
                self.width as isize,
                self.height as isize,
            )
        };
        let height = rendered_view_height(&rendered);
        let (last, last_height) = if collapsed {
            (self.last_collapsed.clone(), self.last_collapsed_height)
        } else {
            (self.last_rendered.clone(), self.last_rendered_height)
        };
        if self.should_keep_last_pending_render(&rendered, height, &last, last_height) {
            return last;
        }
        if !rendered.is_empty() {
            if collapsed {
                self.last_collapsed = rendered.clone();
                self.last_collapsed_height = height;
            } else {
                self.last_rendered = rendered.clone();
                self.last_rendered_height = height;
            }
        }
        self.with_running_time(rendered)
    }

    /// Go's `withRunningTime` (the inherent helper; the free function
    /// lives in [`super::common`]).
    fn with_running_time(&self, content: String) -> String {
        let msg = self.message.lock().unwrap();
        if msg.hide_tool_progress {
            return content;
        }
        super::common::with_running_time(&content, &msg, self.width as isize)
    }

    /// Go's `ExpandedView`: returns the regular, full tool renderer.
    pub fn expanded_view(&mut self) -> String {
        self.view()
    }

    /// Go's `CollapsedView`: returns a simplified view for use in
    /// collapsed reasoning blocks. Falls back to the regular [`Model::view`]
    /// if no collapsed renderer is provided.
    ///
    /// Deviation: an inherent `&mut self` method rather than the
    /// `CollapsedViewer` trait implementation — the trait takes `&self`
    /// but Go's `CollapsedView` mutates the cache, and no Rust consumer
    /// of [`crate::core::layout::CollapsedViewer`] exists yet.
    pub fn collapsed_view(&mut self) -> String {
        let renderer = self.collapsed_renderer.clone();
        match renderer {
            Some(r) => self.render_with_cache(&r, true),
            None => self.view(),
        }
    }

    /// Go's `shouldKeepLastPendingRender`.
    fn should_keep_last_pending_render(
        &self,
        rendered: &str,
        height: usize,
        last: &str,
        last_height: usize,
    ) -> bool {
        let msg = self.message.lock().unwrap();
        if msg.tool_status != ToolStatus::Pending || last.is_empty() {
            return false;
        }
        if rendered.is_empty() || height < last_height {
            return true;
        }
        height == last_height && rendered_content_width(rendered) < rendered_content_width(last)
    }

    /// Go's `StopAnimation`: stops the spinner animation and unregisters
    /// from the animation coordinator. This must be called when the view
    /// is removed from the UI to avoid leaked animation subscriptions.
    pub fn stop_animation(&mut self) {
        if self.spinner_registered {
            self.spinner_registered = false;
            self.spinner.stop();
        }
    }

    /// Go's `isSpinnerActive`.
    fn is_spinner_active(&self) -> bool {
        let msg = self.message.lock().unwrap();
        !msg.hide_tool_progress
            && (msg.tool_status == ToolStatus::Pending || msg.tool_status == ToolStatus::Running)
    }
}

/// Go's `renderedContentWidth`.
fn rendered_content_width(rendered: &str) -> usize {
    let mut total = 0;
    for line in strip_one_trailing_newline(rendered).split('\n') {
        total += ansi::string_width(ansi::strip(line).trim_end_matches(' '));
    }
    total
}

/// Go's `renderedViewHeight`.
fn rendered_view_height(rendered: &str) -> usize {
    if rendered.is_empty() {
        return 0;
    }
    strip_one_trailing_newline(rendered).matches('\n').count() + 1
}

/// Go's `strings.TrimSuffix(s, "\n")` (removes at most one suffix).
fn strip_one_trailing_newline(s: &str) -> &str {
    s.strip_suffix('\n').unwrap_or(s)
}

/// Go's `NoArgsRenderer`: a [`Renderer`] that displays only the tool
/// name and status, without arguments or a result. Useful for tools whose
/// arguments aren't worth surfacing in the UI (e.g. user_prompt, todo
/// helpers). Box it with `Arc::new(no_args_renderer)` to obtain a
/// [`Renderer`].
pub fn no_args_renderer(
    msg: &Message,
    s: &mut Spinner,
    session_state: &dyn SessionStateReader,
    width: isize,
    _height: isize,
) -> String {
    render_tool(msg, s, "", "", width, session_state.hide_tool_results())
}

/// Go's `SimpleRenderer`: creates a renderer that extracts a single
/// string argument and renders it with [`render_tool`]. This covers the
/// most common case where tools just display one argument (like path,
/// command, etc.).
pub fn simple_renderer(extract_arg: impl Fn(&str) -> String + Send + Sync + 'static) -> Renderer {
    Arc::new(
        move |msg: &Message,
              s: &mut Spinner,
              session_state: &dyn SessionStateReader,
              width: isize,
              _height: isize|
              -> String {
            let arg = if msg.tool_call.function.arguments.is_empty() {
                String::new()
            } else {
                extract_arg(&msg.tool_call.function.arguments)
            };
            render_tool(msg, s, &arg, "", width, session_state.hide_tool_results())
        },
    )
}

/// Go's `SimpleRendererWithResult`: creates a renderer that extracts a
/// single string argument and also shows a result/summary after
/// completion.
pub fn simple_renderer_with_result(
    extract_arg: impl Fn(&str) -> String + Send + Sync + 'static,
    extract_result: impl Fn(&Message) -> String + Send + Sync + 'static,
) -> Renderer {
    Arc::new(
        move |msg: &Message,
              s: &mut Spinner,
              session_state: &dyn SessionStateReader,
              width: isize,
              _height: isize|
              -> String {
            let arg = if msg.tool_call.function.arguments.is_empty() {
                String::new()
            } else {
                extract_arg(&msg.tool_call.function.arguments)
            };

            let result = if msg.tool_status == ToolStatus::Completed
                || msg.tool_status == ToolStatus::Error
            {
                extract_result(msg)
            } else {
                String::new()
            };

            render_tool(msg, s, &arg, &result, width, session_state.hide_tool_results())
        },
    )
}