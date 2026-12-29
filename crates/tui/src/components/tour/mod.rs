//! Port of `docker-agent/pkg/tui/components/tour` (`tour.go` + `steps.go`):
//! the interactive getting-started tour. A floating card teaches docker
//! agent by doing: each step waits for the user to perform the action it
//! describes (or advances manually) and observes the TUI's message stream
//! to detect completion. The card never steals focus.

mod steps;

use std::time::Duration;

use crate::core;
use crate::lipgloss::{self, Layer, Position};
use crate::messages;
use crate::styles;
use crate::tea::{self, Cmd, Msg};

use steps::build_steps;

/// How long the "step done" flash stays on screen before the tour advances
/// to the next step on its own (`celebrationDelay`).
const CELEBRATION_DELAY: Duration = Duration::from_millis(1500);

const MAX_CARD_WIDTH: usize = 46;

/// Moves the tour past a completed step once its celebration flash has been
/// shown. The step index guards against stale ticks after a manual skip already
/// advanced the tour (`advanceMsg`).
struct AdvanceMsg {
    step: usize,
}

/// One stop of the tour. A step with a check function completes when the
/// check matches an observed message; a step without one is a read step that
/// the user advances manually (Enter).
struct Step {
    title: &'static str,
    body: &'static str,
    action: &'static str,
    check: Option<fn(&Msg) -> bool>,
    celebrate: &'static str,
}

/// The tour engine plus its floating card (`tour.Model`). The zero value is
/// inactive; use [`new`].
#[derive(Default)]
pub struct Model {
    steps: Vec<Step>,
    idx: usize,
    active: bool,
    celebrating: bool,
    width: usize,
    height: usize,
    content_bottom: usize,
}

/// Returns an inactive tour with the built-in steps (`tour.New`).
pub fn new() -> Model {
    Model {
        steps: build_steps(),
        ..Default::default()
    }
}

impl Model {
    /// Reports whether the tour is currently running (`Active`).
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// (Re)starts the tour from the first step (`Start`).
    pub fn start(&mut self) {
        self.idx = 0;
        self.celebrating = false;
        self.active = true;
    }

    /// Stops the tour early and reports it as not completed (`Quit`).
    pub fn quit(&mut self) -> Cmd {
        if !self.is_active() {
            return Cmd::none();
        }
        self.active = false;
        core::cmd_handler(messages::TourFinishedMsg { completed: false })
    }

    /// Records the window size and the row where the content area ends
    /// (just above the resize handle), both used to position the card
    /// (`SetSize`).
    pub fn set_size(&mut self, width: usize, height: usize, content_bottom: usize) {
        self.width = width;
        self.height = height;
        self.content_bottom = content_bottom;
    }

    /// Inspects a message flowing through the TUI and completes the current
    /// step when the user performed its action (`Observe`). It never consumes
    /// the message; the returned command only drives the tour's own
    /// progression.
    pub fn observe(&mut self, msg: &Msg) -> Cmd {
        if !self.is_active() {
            return Cmd::none();
        }

        if let Some(adv) = msg.downcast_ref::<AdvanceMsg>() {
            if self.celebrating && adv.step == self.idx {
                return self.next();
            }
            return Cmd::none();
        }

        if self.celebrating {
            return Cmd::none();
        }
        let current = &self.steps[self.idx];
        let Some(check) = current.check else {
            return Cmd::none();
        };
        if !check(msg) {
            return Cmd::none();
        }

        self.celebrating = true;
        let step_idx = self.idx;
        tea::tick(CELEBRATION_DELAY, move |_| {
            tea::msg(AdvanceMsg { step: step_idx })
        })
    }

    /// The manual progression driven by the Enter key: it skips the
    /// celebration wait, moves past a read step, or skips an action step the
    /// user does not want to perform (`Advance`).
    pub fn advance(&mut self) -> Cmd {
        if !self.is_active() {
            return Cmd::none();
        }
        self.next()
    }

    /// Moves to the following step, ending the tour after the last one.
    fn next(&mut self) -> Cmd {
        self.celebrating = false;
        if self.idx + 1 >= self.steps.len() {
            self.active = false;
            return core::cmd_handler(messages::TourFinishedMsg { completed: true });
        }
        self.idx += 1;
        Cmd::none()
    }

    /// Reports whether the tour is showing its final step (`OnLastStep`).
    pub fn on_last_step(&self) -> bool {
        self.is_active() && self.idx + 1 == self.steps.len()
    }

    /// Returns the floating card as a lipgloss layer anchored to the
    /// bottom-right of the content area, below the sidebar's agent info and
    /// tools so it hides as little as possible. None when the tour is inactive
    /// (`Layer`).
    pub fn layer(&self) -> Option<Layer> {
        if !self.is_active() || self.width < 20 || self.height < 10 {
            return None;
        }

        let view = self.view();
        let col = self
            .width
            .saturating_sub(lipgloss::width(&view))
            .saturating_sub(1)
            .max(1) as i32;
        let row = self
            .content_bottom
            .saturating_sub(lipgloss::height(&view))
            .max(1) as i32;
        Some(lipgloss::new_layer(view).x(col).y(row))
    }

    fn view(&self) -> String {
        let st = styles::current();
        let card_width = MAX_CARD_WIDTH.min(self.width.saturating_sub(4));
        let frame = st
            .dialog_style
            .clone()
            .border_foreground(&[st.highlight])
            .padding(&[1, 2])
            .width(card_width);
        let content_width = card_width.saturating_sub(frame.get_horizontal_frame_size());

        let body = if self.celebrating {
            self.celebration_view(content_width)
        } else {
            self.step_view(content_width)
        };

        let title = st
            .bold_style
            .clone()
            .foreground(st.highlight)
            .render("Getting started");
        let progress = lipgloss::place_horizontal(
            content_width.saturating_sub(lipgloss::width("Getting started")),
            Position::Right,
            &st.muted_style.render(&self.progress_label()),
            " ",
            None,
        );
        let header = lipgloss::join_horizontal(Position::TOP, &[title.as_str(), progress.as_str()]);

        let separator = st
            .dialog_separator_style
            .render(&"─".repeat(content_width.max(1)));
        let footer = self.footer(content_width);
        let content = lipgloss::join_vertical(
            Position::Left,
            &[header.as_str(), separator.as_str(), "", body.as_str(), "", footer.as_str()],
        );

        frame.render(&content)
    }

    fn step_view(&self, content_width: usize) -> String {
        let st = styles::current();
        let current = &self.steps[self.idx];

        let mut parts: Vec<String> = vec![
            st.highlight_white_style
                .clone()
                .width(content_width)
                .render(current.title),
            String::new(),
            st.secondary_style
                .clone()
                .width(content_width)
                .render(current.body),
        ];
        if !current.action.is_empty() {
            let arrow = st
                .base_style
                .clone()
                .foreground(st.highlight)
                .render("▶ ");
            let action = st
                .base_style
                .clone()
                .width(content_width.saturating_sub(2).max(1))
                .render(current.action);
            parts.push(String::new());
            parts.push(lipgloss::join_horizontal(
                Position::TOP,
                &[arrow.as_str(), action.as_str()],
            ));
        }
        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        lipgloss::join_vertical(Position::Left, &refs)
    }

    fn celebration_view(&self, content_width: usize) -> String {
        let st = styles::current();
        let done = st
            .success_style
            .clone()
            .bold(true)
            .width(content_width)
            .render(&format!("✔ {}", self.steps[self.idx].celebrate));
        let next = st
            .muted_style
            .clone()
            .width(content_width)
            .render("Next stop in a moment… (↵ to jump)");
        lipgloss::join_vertical(Position::Left, &[done.as_str(), "", next.as_str()])
    }

    /// Renders one dot per step: filled for done, target glyph for the
    /// current step, hollow for what's left (`progressLabel`).
    fn progress_label(&self) -> String {
        let mut b = String::new();
        for i in 0..self.steps.len() {
            if i < self.idx || (i == self.idx && self.celebrating) {
                b.push('●');
            } else if i == self.idx {
                b.push('◉');
            } else {
                b.push('○');
            }
        }
        b
    }

    fn footer(&self, content_width: usize) -> String {
        let enter_hint = if self.on_last_step() {
            "finish"
        } else if self.celebrating || self.steps[self.idx].check.is_none() {
            "continue"
        } else {
            "skip step"
        };

        let st = styles::current();
        let line = format!(
            "{}{}{}{}",
            st.highlight_white_style.render("↵"),
            st.muted_style.render(&format!(" {enter_hint}  ")),
            st.highlight_white_style.render("Esc"),
            st.muted_style.render(" quit tour"),
        );
        lipgloss::place_horizontal(content_width.max(1), Position::Right, &line, " ", None)
    }
}

#[cfg(test)]
#[path = "tour_test.rs"]
mod tour_test;
