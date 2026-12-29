//! Port of `docker-agent/pkg/tui/dialog/side_query.go`.

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use ruagent_core::context::Context;
use tokio::sync::mpsc;

use crate::animation::{timed_step, CHAT_SPINNER_FRAME_DURATION};
use crate::ansi;
use crate::bubbles::key::{self, Binding};
use crate::clipboard;
use crate::components::markdown;
use crate::components::notification;
use crate::components::scrollview;
use crate::core::input::Text;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{
    center_position, close_dialog_cmd, render_help_keys, render_separator, BaseDialog,
};
use crate::dialog::common::dialog::Dialog;
use crate::lipgloss;
use crate::styles;
use crate::tea::{self, Cmd, KeyPressMsg, Msg, WindowSizeMsg};

/// Executes a `/btw` side question against context captured when the request
/// started, streaming answer chunks through `emit` (`SideQueryRunner`).
pub type SideQueryRunner = Arc<
    dyn Fn(
            Context,
            String,
            Arc<dyn Fn(String) + Send + Sync>,
        ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>>
        + Send
        + Sync,
>;

#[derive(Debug, Clone)]
pub(crate) struct SideQueryResult {
    text: String,
    err: Option<String>,
    done: bool,
}

/// Carries a streamed `/btw` answer chunk or terminal result back to the owning
/// dialog (`SideQueryUpdateMsg`).
#[derive(Debug, Clone)]
pub struct SideQueryUpdateMsg {
    owner: usize,
    generation: usize,
    result: SideQueryResult,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SideQueryTickMsg {
    pub(crate) owner: usize,
}

pub(crate) const SIDE_QUERY_FRAME_DURATION: Duration = CHAT_SPINNER_FRAME_DURATION;

#[derive(Debug, Clone)]
struct SideQueryKeyMap {
    close: Binding,
    ask: Binding,
    retry: Binding,
    copy: Binding,
}

impl Default for SideQueryKeyMap {
    fn default() -> Self {
        Self {
            close: Binding::new().with_keys(&["esc"]).with_help("Esc", "close"),
            ask: Binding::new()
                .with_keys(&["enter"])
                .with_help("Enter", "ask"),
            retry: Binding::new().with_keys(&["r"]).with_help("r", "retry"),
            copy: Binding::new().with_keys(&["c"]).with_help("c", "copy"),
        }
    }
}

pub(crate) struct SideQueryDialog {
    base: BaseDialog,
    ctx: Context,
    cancel_child: Option<Context>,
    run: SideQueryRunner,
    status: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    input: Text,
    key_map: SideQueryKeyMap,
    question: String,
    answer: String,
    err: Option<String>,
    pub(crate) running: bool,
    closed: bool,
    generation: usize,
    updates: Option<Arc<tokio::sync::Mutex<mpsc::Receiver<SideQueryResult>>>>,
    scrollview: scrollview::Model,
    pub(crate) frame: usize,
    started_at: SystemTime,
    pub(crate) now: Option<Arc<dyn Fn() -> SystemTime + Send + Sync>>,
}

/// Creates the `/btw` dialog (`NewSideQueryDialog`).
pub fn new_side_query_dialog(
    ctx: &Context,
    question: &str,
    run: SideQueryRunner,
    status: Option<Arc<dyn Fn() -> String + Send + Sync>>,
) -> Box<dyn Dialog> {
    Box::new(SideQueryDialog::new_inner(ctx, question, run, status))
}

impl SideQueryDialog {
    pub(crate) fn new_inner(
        ctx: &Context,
        question: &str,
        run: SideQueryRunner,
        status: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    ) -> Self {
        let mut input = Text::new_text();
        input.placeholder = "Ask a side question…".to_string();
        input.set_virtual_cursor(true);
        input.char_limit = 8192;
        input.focus();

        Self {
            base: BaseDialog::new(),
            ctx: ctx.clone(),
            cancel_child: None,
            run,
            status,
            input,
            key_map: SideQueryKeyMap::default(),
            question: question.trim().to_string(),
            answer: String::new(),
            err: None,
            running: false,
            closed: false,
            generation: 0,
            updates: None,
            scrollview: scrollview::Model::new()
                .with_key_map(Some(scrollview::read_only_scroll_key_map()))
                .with_reserve_scrollbar_space(true),
            frame: 0,
            started_at: SystemTime::UNIX_EPOCH,
            now: None,
        }
    }

    pub(crate) fn owner_id(&self) -> usize {
        self as *const Self as usize
    }

    fn current_time(&self) -> SystemTime {
        match &self.now {
            Some(f) => f(),
            None => SystemTime::now(),
        }
    }

    fn start(&mut self) -> Cmd {
        if self.closed || self.running {
            return Cmd::none();
        }
        self.input.blur();
        self.running = true;
        self.answer.clear();
        self.err = None;
        self.frame = 0;
        self.started_at = self.current_time();
        self.generation += 1;

        let child = self.ctx.child();
        self.cancel_child = Some(child.clone());
        let (tx, rx) = mpsc::channel(32);
        let rx = Arc::new(tokio::sync::Mutex::new(rx));
        self.updates = Some(rx);

        let run = Arc::clone(&self.run);
        let question = self.question.clone();
        let work = Cmd::new(async move {
            let emit_tx = tx.clone();
            let emit_ctx = child.clone();
            let emit: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |text| {
                if !emit_ctx.is_cancelled() {
                    let _ = emit_tx.try_send(SideQueryResult {
                        text,
                        err: None,
                        done: false,
                    });
                }
            });
            let res = run(child.clone(), question, emit).await;
            if !child.is_cancelled() {
                let _ = tx
                    .send(SideQueryResult {
                        text: String::new(),
                        err: res.err(),
                        done: true,
                    })
                    .await;
            }
            child.cancel.cancel();
            None
        });

        tea::batch(vec![work, self.wait(), self.tick()])
    }

    fn wait(&self) -> Cmd {
        let Some(rx) = self.updates.clone() else {
            return Cmd::none();
        };
        let generation = self.generation;
        let owner = self.owner_id();
        Cmd::new(async move {
            let mut guard = rx.lock().await;
            let result = match guard.recv().await {
                Some(r) => r,
                None => SideQueryResult {
                    text: String::new(),
                    err: None,
                    done: true,
                },
            };
            Some(tea::msg(SideQueryUpdateMsg {
                owner,
                generation,
                result,
            }))
        })
    }

    fn tick(&self) -> Cmd {
        let owner = self.owner_id();
        tea::tick(SIDE_QUERY_FRAME_DURATION, move |_| {
            Box::new(SideQueryTickMsg { owner })
        })
    }

    fn dimensions(&self) -> (i32, i32, i32) {
        let mut width = (self.base.width() * 70 / 100).max(7);
        if self.base.width() < 70 {
            width = (self.base.width() - 2).max(7);
        }
        let st = styles::current();
        let content_width = (width - st.dialog_style.get_horizontal_frame_size() as i32).max(1);
        let max_height = (self.base.height() * 80 / 100).max(5);
        (width, content_width, max_height)
    }

    fn header(&mut self, width: i32) -> String {
        let st = styles::current();
        let mut parts = vec![
            st.dialog_title_style
                .clone()
                .width(width.max(0) as usize)
                .render("By the way"),
            render_separator(width),
            st.muted_style
                .clone()
                .width(width.max(0) as usize)
                .render("No tools · Not saved to chat"),
            String::new(),
        ];
        if self.question.is_empty() {
            self.input.set_width((width - 2).max(1) as usize);
            parts.push(self.input.view());
        } else {
            let flat = ansi::strip(&self.question).replace('\n', " ");
            let q = ansi::truncate(&flat, width.max(0) as usize, "…");
            parts.push(
                st.dialog_question_style
                    .clone()
                    .width(width.max(0) as usize)
                    .render(&q),
            );
            parts.push(render_separator(width));
        }
        parts.join("\n")
    }

    fn render(&mut self) -> String {
        let (width, content_width, max_height) = self.dimensions();
        let header = self.header(content_width);
        let mut help = vec!["Enter", "ask", "Esc", "close"];
        let status = match &self.status {
            Some(f) => format!("Main agent: {}", f()),
            None => String::new(),
        };
        if !self.question.is_empty() {
            help = vec!["↑↓", "scroll", "c", "copy", "Esc", "close"];
        }
        if self.running {
            help = vec!["↑↓", "scroll", "Esc", "cancel & close"];
        }
        if self.err.is_some() {
            help = vec!["r", "retry", "c", "copy", "Esc", "close"];
        }
        let st = styles::current();
        let help_strings: Vec<String> = help.into_iter().map(String::from).collect();
        let footer = format!(
            "{}\n{}",
            st.muted_style
                .clone()
                .width(content_width.max(0) as usize)
                .render(&status),
            render_help_keys(content_width, &help_strings)
        );
        let mut parts = vec![header.clone()];
        if !self.question.is_empty() {
            let mut body = self.answer.clone();
            if self.running {
                let frames = ["⠋", "⠙", "⠹", "⠸"];
                body.push_str(&format!(
                    "\n\n{} Answering…",
                    frames[self.frame % frames.len()]
                ));
            }
            if let Some(err) = &self.err {
                body.push_str(&format!("\n\nIncomplete: {err}"));
            }
            let inner_w = (content_width - self.scrollview.reserved_cols() as i32).max(1) as usize;
            let rendered = markdown::new_renderer_without_copy_icon(inner_w).render(&body);
            let lines: Vec<String> = rendered
                .trim_end_matches('\n')
                .split('\n')
                .map(String::from)
                .collect();
            let pad = st.dialog_style.get_padding();
            let mar = st.dialog_style.get_margin();
            let v_chrome =
                (st.dialog_style.get_vertical_border_size() + pad[0] + pad[2] + mar[0] + mar[2])
                    as i32;
            let avail = max_height
                - v_chrome
                - lipgloss::height(&header) as i32
                - lipgloss::height(&footer) as i32
                - 2;
            let height = (lines.len() as i32).min(avail).max(1) as usize;
            let at_bottom = self.scrollview.scroll_offset() >= lines.len().saturating_sub(height);
            self.scrollview
                .set_size(content_width.max(0) as usize, height);
            let len = lines.len();
            self.scrollview.set_content(lines, len);
            if at_bottom {
                self.scrollview.scroll_to_bottom();
            }
            parts.push(self.scrollview.view());
        }
        parts.push(footer);
        st.dialog_style
            .clone()
            .width(width.max(0) as usize)
            .render(&parts.join("\n\n"))
    }
}

impl Sizeable for SideQueryDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for SideQueryDialog {
    fn init(&mut self) -> Cmd {
        if !self.question.is_empty() {
            return self.start();
        }
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        if self.closed {
            return Cmd::none();
        }
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        if let Some(upd) = msg.downcast_ref::<SideQueryUpdateMsg>() {
            if upd.owner != self.owner_id() || upd.generation != self.generation || !self.running {
                return Cmd::none();
            }
            self.answer.push_str(&upd.result.text);
            if upd.result.done {
                self.running = false;
                self.err = upd.result.err.clone();
                return Cmd::none();
            }
            return self.wait();
        }
        if let Some(tick) = msg.downcast_ref::<SideQueryTickMsg>() {
            if tick.owner == self.owner_id() && self.running {
                let elapsed = self
                    .current_time()
                    .duration_since(self.started_at)
                    .unwrap_or_default();
                self.frame = timed_step(elapsed, SIDE_QUERY_FRAME_DURATION);
                return self.tick();
            }
            return Cmd::none();
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            if key::matches(k, &[&self.key_map.close]) {
                self.close();
                return close_dialog_cmd();
            }
            if key::matches(k, &[&self.key_map.ask]) && self.question.is_empty() {
                self.question = self.input.value().trim().to_string();
                if !self.question.is_empty() {
                    return self.start();
                }
            }
            if key::matches(k, &[&self.key_map.retry]) && self.err.is_some() && !self.running {
                return self.start();
            }
            if key::matches(k, &[&self.key_map.copy])
                && !self.question.is_empty()
                && !self.running
                && !self.answer.is_empty()
            {
                let _ = clipboard::write(&self.answer);
                return notification::success_cmd("Answer copied to clipboard.");
            }
        }
        if self.question.is_empty() {
            return self.input.update(&msg);
        }
        let (_, cmd) = self.scrollview.update(&msg);
        cmd
    }

    fn view(&mut self) -> String {
        let rendered = self.render();
        let (width, content_width, _) = self.dimensions();
        let (row, col) = center_position(
            self.base.width(),
            self.base.height(),
            width,
            lipgloss::height(&rendered) as i32,
        );
        let header = self.header(content_width);
        let st = styles::current();
        self.scrollview.set_position(
            col + st.dialog_style.get_border_left_size() as i32
                + st.dialog_style.get_padding()[3] as i32,
            row + st.dialog_style.get_border_top_size() as i32
                + st.dialog_style.get_padding()[0] as i32
                + lipgloss::height(&header) as i32
                + 1,
        );
        rendered
    }
}

impl Dialog for SideQueryDialog {
    fn position(&mut self) -> (i32, i32) {
        let (width, _, _) = self.dimensions();
        let rendered = self.render();
        center_position(
            self.base.width(),
            self.base.height(),
            width,
            lipgloss::height(&rendered) as i32,
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.scrollview)
    }

    fn close(&mut self) {
        self.closed = true;
        if let Some(child) = &self.cancel_child {
            child.cancel.cancel();
        }
    }
}

#[cfg(test)]
#[path = "side_query_test.rs"]
mod side_query_test;
