//! Port of `docker-agent/pkg/tui/composer_height.go`, `composer_layout.go`,
//! and `composer_context.go`.

use std::time::Duration;

use crate::animation::{ease_out_cubic, Transition, MEDIUM_DURATION, SHORT_DURATION};
use crate::ansi;
use crate::components::contextbar;
use crate::styles;
use crate::tea::Cmd;

#[allow(dead_code)]
pub(crate) const COMPOSER_MIN_ROWS: usize = 1;
#[allow(dead_code)]
pub(crate) const EDITOR_SHRINK_DELAY: Duration = MEDIUM_DURATION;
#[allow(dead_code)]
pub(crate) const EDITOR_SHRINK_DURATION: Duration = SHORT_DURATION;

#[allow(dead_code)]
pub(crate) struct ComposerHeight {
    pub(crate) rows: usize,
    pub(crate) target: usize,
    pub(crate) from: usize,
    pub(crate) manual_rows: usize,
    pub(crate) extra_rows: usize,
    pub(crate) chrome_rows: usize,
    pub(crate) column_width: usize,
    pub(crate) separator_rows: usize,
    pub(crate) tab_rows: usize,
    pub(crate) strip_rows: usize,
    pub(crate) footer_rows: usize,
    pub(crate) indicator_rows: usize,
    pub(crate) history_value: String,
    pub(crate) focus_motion: bool,
    pub(crate) motion: Transition,
}

impl ComposerHeight {
    pub(crate) fn new(ar: &std::sync::Arc<crate::animation::Runtime>) -> Self {
        Self {
            rows: 0,
            target: 0,
            from: 0,
            manual_rows: 0,
            extra_rows: 0,
            chrome_rows: 0,
            column_width: 0,
            separator_rows: 0,
            tab_rows: 0,
            strip_rows: 0,
            footer_rows: 0,
            indicator_rows: 0,
            history_value: String::new(),
            focus_motion: false,
            motion: Transition::new(ar.clone()),
        }
    }
}

/// Geometry shared by painting, completion, and pointer routing (`composerDock`).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ComposerDock {
    pub(crate) width: usize,
    pub(crate) banner_top: usize,
    pub(crate) separator_top: usize,
    pub(crate) tabs_top: usize,
    pub(crate) editor_top: usize,
    pub(crate) strip_top: usize,
    pub(crate) footer_top: usize,
}

impl ComposerDock {
    #[allow(dead_code)]
    pub(crate) fn contains_x(self, x: i32) -> bool {
        x >= 0 && (x as usize) < self.width
    }

    pub(crate) fn tab_origin(self) -> usize {
        styles::EDITOR_H_MARGIN.min(self.width / 2)
    }

    #[allow(dead_code)]
    pub(crate) fn contains_tab_x(self, x: i32) -> bool {
        let orig = self.tab_origin() as i32;
        x >= orig && x < orig + self.tab_width() as i32
    }

    pub(crate) fn tab_width(self) -> usize {
        self.width.saturating_sub(2 * self.tab_origin())
    }

    pub(crate) fn strip_origin(self) -> usize {
        let st = styles::current();
        if self.width <= st.editor_style.get_horizontal_frame_size() + 2 {
            return 0;
        }
        self.tab_origin()
    }

    pub(crate) fn strip_width(self) -> usize {
        self.width.saturating_sub(2 * self.strip_origin())
    }
}

pub(crate) fn composer_rows(view: &str, x: usize, width: usize, height: usize) -> String {
    let mut rows = Vec::with_capacity(height);
    for row in view.split('\n') {
        if rows.len() == height {
            break;
        }
        rows.push(format!(
            "{}{}",
            " ".repeat(x),
            ansi::truncate(row, width, "")
        ));
    }
    while rows.len() < height {
        rows.push(String::new());
    }
    rows.join("\n")
}

#[allow(dead_code)]
pub(crate) fn delayed_editor_shrink(t: f64) -> f64 {
    let total = (EDITOR_SHRINK_DELAY + EDITOR_SHRINK_DURATION).as_secs_f64();
    let delay = EDITOR_SHRINK_DELAY.as_secs_f64();
    if total <= delay || t <= delay / total {
        return 0.0;
    }
    let local = (t * total - delay) / (total - delay);
    ease_out_cubic(local.clamp(0.0, 1.0))
}

#[allow(dead_code)]
pub(crate) fn settle_height_cmd(
    c: &mut ComposerHeight,
    target: usize,
    ceiling: usize,
    focus_changed: bool,
    current_editor_value: &str,
    focused_content: bool,
    pane_hidden: bool,
) -> Cmd {
    if c.rows > ceiling {
        c.motion.cancel();
        c.rows = ceiling;
    }
    if !c.history_value.is_empty() && c.history_value != current_editor_value {
        c.history_value.clear();
    }
    if !focus_changed && c.focus_motion && c.motion.running() && c.target == target {
        return Cmd::none();
    }
    if c.rows == 0
        || target == c.rows
        || pane_hidden
        || (!focus_changed
            && (c.manual_rows != 0 || (target > c.rows && c.history_value.is_empty())))
    {
        c.motion.cancel();
        c.rows = target;
        c.target = target;
        c.history_value.clear();
        return Cmd::none();
    }
    let (duration, ease): (Duration, fn(f64) -> f64) =
        if target < c.rows && !focused_content && !focus_changed {
            (
                EDITOR_SHRINK_DELAY + EDITOR_SHRINK_DURATION,
                delayed_editor_shrink,
            )
        } else {
            (EDITOR_SHRINK_DURATION, ease_out_cubic)
        };
    if c.motion.running() && c.target == target && c.motion.duration() == duration {
        return Cmd::none();
    }
    c.from = c.rows;
    c.target = target;
    c.focus_motion = focus_changed;
    c.motion.start(duration, Some(ease))
}

pub(crate) fn context_bar_height() -> usize {
    contextbar::HEIGHT
}
