//! Port of `docker-agent/pkg/tui/components/scrollview/visibility.go`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use crate::animation::{Runtime, Subscription, TickMsg, FAST_DURATION, MEDIUM_DURATION};
use crate::styles;
use crate::tea::{self, Cmd, MouseButton, MouseReleaseMsg};

use super::Model;

const SCROLLBAR_HOLD: Duration = Duration::from_millis(MEDIUM_DURATION.as_millis() as u64 * 2);
const SCROLLBAR_FADE: Duration = FAST_DURATION;

pub(crate) struct ScrollbarVisibility {
    pub(crate) clock: Option<Arc<Runtime>>,
    pub(crate) ticks: Option<Subscription>,
    pub(crate) alpha: f64,
    pub(crate) hold_until: Duration,
    pub(crate) x: i32,
    pub(crate) y: i32,
}

impl Default for ScrollbarVisibility {
    fn default() -> Self {
        Self {
            clock: None,
            ticks: None,
            alpha: 0.0,
            hold_until: Duration::ZERO,
            x: -1,
            y: -1,
        }
    }
}

impl Model {
    /// Binds scrollbar animation to the owning program's clock.
    pub fn set_animation_runtime(&mut self, clock: Option<Arc<Runtime>>) {
        let same = match (&self.visibility.clock, &clock) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        if same {
            return;
        }
        self.clear_scrollbar_pointer();
        self.visibility.clock = clock.clone();
        self.visibility.ticks = clock.as_ref().map(Runtime::subscribe);
    }

    /// Called by owners when user input moves their viewport.
    pub fn reveal_scrollbar(&mut self) -> Cmd {
        let Some(clock) = &self.visibility.clock else {
            return Cmd::none();
        };
        if !self.needs_scrollbar() || self.height == 0 {
            return Cmd::none();
        }
        self.visibility.hold_until = clock.now() + SCROLLBAR_HOLD;
        self.sync_scrollbar_animation()
    }

    pub fn fade_out_scrollbar(&mut self) -> Cmd {
        self.visibility.hold_until = Duration::ZERO;
        self.set_scrollbar_pointer(-1, -1)
    }

    /// Observes motion without taking mouse capture. Negative coordinates clear hover.
    pub fn set_scrollbar_pointer(&mut self, x: i32, y: i32) -> Cmd {
        let was_hovered = self.pointer_over_scrollbar();
        self.visibility.x = x;
        self.visibility.y = y;
        if let Some(clock) = &self.visibility.clock {
            if !was_hovered && self.pointer_over_scrollbar() {
                self.visibility.hold_until = clock.now() + SCROLLBAR_HOLD;
            }
        }
        self.sync_scrollbar_animation()
    }

    pub(crate) fn pointer_over_scrollbar(&self) -> bool {
        const PROXIMITY: i32 = 2;
        let v = &self.visibility;
        let sb_x = self.scrollbar_x();
        self.needs_scrollbar()
            && v.x >= 0
            && v.y >= 0
            && v.x >= self.x_pos.max(sb_x - PROXIMITY)
            && v.x <= (sb_x + PROXIMITY).min(self.x_pos + self.width as i32)
            && v.y >= self.y_pos
            && v.y < self.y_pos + self.height as i32
    }

    pub(crate) fn reconcile_scrollbar_visibility(&mut self) {
        if !self.needs_scrollbar() || self.height == 0 {
            self.reset_scrollbar_presentation();
            return;
        }
        let ticks_active = self
            .visibility
            .ticks
            .as_ref()
            .is_some_and(Subscription::is_active);
        if ticks_active
            || self.visibility.alpha == 0.0
            || self.is_dragging()
            || self.pointer_over_scrollbar()
        {
            return;
        }
        self.visibility.alpha = 0.0;
        self.visibility.hold_until = Duration::ZERO;
    }

    pub(crate) fn sync_scrollbar_animation(&mut self) -> Cmd {
        let Some(clock) = &self.visibility.clock else {
            return Cmd::none();
        };
        if !self.needs_scrollbar() || self.height == 0 {
            return Cmd::none();
        }
        let wants_visible = self.pointer_over_scrollbar() || self.is_dragging();
        let now = clock.now();
        let v = &mut self.visibility;
        let Some(ticks) = &mut v.ticks else {
            return Cmd::none();
        };
        if (wants_visible && v.alpha < 1.0)
            || (!wants_visible && v.alpha > 0.0)
            || now < v.hold_until
        {
            return ticks.start();
        }
        ticks.stop();
        Cmd::none()
    }

    /// Paints a new opacity only on accepted shared ticks.
    pub fn update_scrollbar_animation(&mut self, tick: &TickMsg) {
        let active = self
            .visibility
            .ticks
            .as_ref()
            .is_some_and(Subscription::is_active);
        if !active {
            return;
        }
        if !self.needs_scrollbar() || self.height == 0 {
            self.clear_scrollbar_pointer();
            return;
        }
        let (before, after) = tick.elapsed_bounds();
        let hovered_or_dragging = self.pointer_over_scrollbar() || self.is_dragging();
        let fade_secs = SCROLLBAR_FADE.as_secs_f64();
        let v = &mut self.visibility;
        let old = v.alpha;
        if hovered_or_dragging {
            let dt = after.saturating_sub(before).as_secs_f64();
            v.alpha = (v.alpha + dt / fade_secs).min(1.0);
        } else {
            let end_of_hold = after.min(before.max(v.hold_until));
            let hold_dt = end_of_hold.saturating_sub(before).as_secs_f64();
            let fade_dt = after.saturating_sub(end_of_hold).as_secs_f64();
            v.alpha = (v.alpha + hold_dt / fade_secs).min(1.0);
            v.alpha = (v.alpha - fade_dt / fade_secs).max(0.0);
        }
        if old != v.alpha {
            tick.mark_dirty();
        }
        if after >= v.hold_until
            && ((v.alpha == 1.0 && hovered_or_dragging) || v.alpha == 0.0)
        {
            if let Some(ticks) = &mut v.ticks {
                ticks.stop();
            }
        }
    }

    /// Places a viewport during rendering and reports whether its scrollbar
    /// must be repainted.
    pub fn set_position_and_reconcile_scrollbar(&mut self, x: i32, y: i32) -> bool {
        let before = self.scrollbar_opacity();
        self.set_position(x, y);
        let ticks_active = self
            .visibility
            .ticks
            .as_ref()
            .is_some_and(Subscription::is_active);
        if self.visibility.clock.is_some() && !ticks_active && self.pointer_over_scrollbar() {
            self.visibility.alpha = 1.0;
        }
        self.scrollbar_opacity() != before
    }

    pub fn scrollbar_opacity(&self) -> f64 {
        if self.visibility.clock.is_none() {
            if self.pointer_over_scrollbar() || self.is_dragging() {
                1.0
            } else {
                0.0
            }
        } else {
            self.visibility.alpha
        }
    }

    pub(crate) fn scrollbar_lines(&mut self) -> Vec<String> {
        let alpha = self.scrollbar_opacity();
        if alpha <= 0.0 {
            return Vec::new();
        }
        let Some(lines) = self.sb.view_lines() else {
            return Vec::new();
        };
        if alpha >= 1.0 {
            return lines.to_vec();
        }
        let palette = styles::current_fade_palette();
        let mut paint = HashMap::<String, String>::with_capacity(2);
        lines
            .iter()
            .map(|line| {
                if let Some(faded) = paint.get(line) {
                    faded.clone()
                } else {
                    let faded = palette.fade_line(line, alpha);
                    paint.insert(line.clone(), faded.clone());
                    faded
                }
            })
            .collect()
    }

    /// Resets presentation and releases capture on a surface no longer receiving input.
    pub fn clear_scrollbar_pointer(&mut self) {
        self.visibility.x = -1;
        self.visibility.y = -1;
        self.reset_scrollbar_presentation();
    }

    pub(crate) fn reset_scrollbar_presentation(&mut self) {
        self.visibility.alpha = 0.0;
        self.visibility.hold_until = Duration::ZERO;
        if let Some(ticks) = &mut self.visibility.ticks {
            ticks.stop();
        }
        if self.is_dragging() {
            let release = tea::msg(MouseReleaseMsg(crate::tea::Mouse {
                button: MouseButton::Left,
                ..Default::default()
            }));
            self.sb.update(&release);
        }
    }

    pub(crate) fn on_scrollbar(&self, x: i32, y: i32) -> bool {
        self.needs_scrollbar()
            && x == self.scrollbar_x()
            && y >= self.y_pos
            && y < self.y_pos + self.height as i32
    }
}
