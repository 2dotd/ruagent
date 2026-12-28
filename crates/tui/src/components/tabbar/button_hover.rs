//! Port of `docker-agent/pkg/tui/components/tabbar/button_hover.go`.

use std::time::Duration;

use crate::animation::{TickMsg, FAST_DURATION};
use crate::lipgloss::{self, Color, Style};
use crate::styles;
use crate::tea::Cmd;

use super::TabBar;

pub(crate) const BUTTON_HOVER_DURATION: Duration = FAST_DURATION;
pub(crate) const BUTTON_PULSE_DURATION: Duration = Duration::from_millis(280);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub(crate) struct TabButton {
    pub session_id: String,
    pub plus: bool,
}

impl TabButton {
    fn is_empty(&self) -> bool {
        self.session_id.is_empty() && !self.plus
    }
}

pub(crate) fn button_style(
    st: &styles::Styles,
    mut bg: Color,
    mut fg: Color,
    hover: f64,
    pulse: f64,
) -> Style {
    if hover > 0.0 {
        bg = styles::blend_color(bg, st.background_alt, 0.3 * hover);
        fg = styles::blend_color(fg, st.text_bright, 0.3 * hover);
    }
    if pulse > 0.0 {
        bg = styles::blend_color(bg, st.selected, 0.7 * pulse);
        fg = styles::blend_color(fg, st.text_bright, 0.7 * pulse);
    }
    lipgloss::new_style().background(bg).foreground(fg)
}

impl TabBar {
    pub(crate) fn hover_fraction(&self, button: &TabButton) -> f64 {
        self.button_hover.fraction(button)
    }

    pub(crate) fn plus_style(&self) -> Style {
        let st = styles::current();
        let pulse = if self.plus_pulse.running() {
            1.0 - self.plus_pulse.value()
        } else {
            0.0
        };
        button_style(
            &st,
            st.background,
            styles::muted_contrast_fg(st.background),
            self.hover_fraction(&TabButton {
                session_id: String::new(),
                plus: true,
            }),
            pulse,
        )
    }

    /// Handles tab-local pointer cells; a negative `x` leaves the strip.
    pub fn update_hover(&mut self, x: isize) -> Cmd {
        let mut target = TabButton::default();
        if !self.drag.active && x >= 0 {
            let ux = x as usize;
            for z in &self.zones {
                if ux >= z.start_x && ux < z.end_x {
                    if z.is_plus {
                        target.plus = true;
                    } else if z.is_close && z.tab_idx >= 0 && (z.tab_idx as usize) < self.tabs.len()
                    {
                        target.session_id = self.tabs[z.tab_idx as usize].session_id.clone();
                    }
                    break;
                }
            }
        }
        if target == self.hovered_button {
            return Cmd::none();
        }
        self.hovered_button = target.clone();
        if target.is_empty() {
            self.button_hover.set(&[])
        } else {
            self.button_hover.set(&[target])
        }
    }

    /// Advances button fades on the owner's clock.
    pub fn tick_hover(&mut self, tick: &TickMsg) {
        if self.button_hover.tick() {
            tick.mark_dirty();
        }
        if self.plus_pulse.running() {
            self.plus_pulse.tick();
            tick.mark_dirty();
        }
    }

    /// Immediately resets pointer hover fades while letting an in-flight click
    /// pulse finish.
    pub fn clear_hover(&mut self) {
        if self.button_hover.clear() {
            self.visual_generation += 1;
        }
        self.hovered_button = TabButton::default();
    }

    /// Immediately resets all hover and click-pulse feedback when the strip
    /// loses visibility or focus.
    pub fn cancel_hover(&mut self) {
        self.clear_hover();
        if self.plus_pulse.running() {
            self.visual_generation += 1;
            self.plus_pulse.cancel();
        }
    }
}
