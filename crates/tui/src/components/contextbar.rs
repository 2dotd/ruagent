//! Port of `docker-agent/pkg/tui/components/contextbar/contextbar.go`.

use std::sync::Arc;
use std::time::Duration;

use crate::animation::{ease_out_cubic, Runtime, TickMsg, Transition};
use crate::lipgloss::{self, new_style, Color};
use crate::styles::{self, blend_color};
use crate::tea::Cmd;

pub const HEIGHT: usize = 1;
pub const BLOCK_FILL: &str = "▄";
const WARNING_THRESHOLD: f64 = 0.45;
const CRITICAL_THRESHOLD: f64 = 0.65;
const ANIM_DURATION: Duration = Duration::from_millis(670);

/// Holds the state for the context-usage bar (`contextbar.Model`).
pub struct Model {
    width: usize,
    pub(crate) context_percent: f64,
    has_reading: bool,

    pub(crate) anim: Transition,
    pub(crate) anim_from: f64,
    pub(crate) anim_to: f64,
}

impl Model {
    /// Creates a context bar owned by `runtime` (`New`).
    pub fn new(runtime: &Arc<Runtime>) -> Self {
        Self {
            width: 0,
            context_percent: 0.0,
            has_reading: false,
            anim: Transition::new(runtime.clone()),
            anim_from: 0.0,
            anim_to: 0.0,
        }
    }

    /// Stops any in-flight animation (`Cancel`).
    pub fn cancel(&mut self) {
        self.anim.cancel();
    }

    /// Sets the available rendering width (`SetWidth`).
    pub fn set_width(&mut self, width: usize) {
        self.width = width;
    }

    /// Updates context-window utilisation with an animated transition (`SetContextUsage`).
    pub fn set_context_usage(&mut self, used: i64, limit: i64) -> Cmd {
        let (used, limit) = if limit <= 0 { (0, 0) } else { (used, limit) };
        self.has_reading = limit > 0;
        let new_percent = usage_percent(used, limit);
        if self.anim.running() && new_percent == self.anim_to {
            return Cmd::none();
        }
        if new_percent == self.context_percent {
            self.cancel();
            return Cmd::none();
        }
        self.anim_from = self.context_percent;
        self.anim_to = new_percent;
        self.anim.start(ANIM_DURATION, Some(ease_out_cubic))
    }

    /// Marks usage as pending while keeping the displayed fill as the next origin (`Hold`).
    pub fn hold(&mut self) {
        self.cancel();
        self.has_reading = false;
    }

    /// Returns the currently displayed usage reading (`Label`).
    pub fn label(&self) -> String {
        if !self.has_reading {
            return String::new();
        }
        format!("{:.0}%", self.context_percent * 100.0)
    }

    /// Reports whether the bar currently renders any fill (`Filled`).
    pub fn filled(&self) -> bool {
        self.context_percent > 0.0
    }

    /// Initializes context-window utilisation without animation (`SetContextUsageDirect`).
    pub fn set_context_usage_direct(&mut self, used: i64, limit: i64) {
        self.has_reading = limit > 0;
        let new_percent = usage_percent(used, limit);
        if limit > 0 && self.anim.running() && new_percent == self.anim_to {
            return;
        }
        self.cancel();
        self.context_percent = new_percent;
        self.anim_from = new_percent;
        self.anim_to = new_percent;
    }

    fn compute_layout(&self) -> BarLayout {
        if self.width == 0 {
            return BarLayout::default();
        }
        let reading = self.label();
        let mut label = if reading.is_empty() {
            " Context —".to_string()
        } else {
            format!(" Context {reading}")
        };
        let mut label_width = lipgloss::width(&label);
        if label_width > self.width {
            label.clear();
            label_width = 0;
        }
        let bar_width = self.width - label_width;
        const WIDEST: usize = " Context 100%".len();
        let scale = if !label.is_empty() && self.width > WIDEST {
            bar_width.min(self.width - WIDEST)
        } else {
            bar_width
        };
        let fill_width = if self.context_percent > 0.0 && bar_width > 0 {
            let rounded = (scale as f64 * self.context_percent).round() as usize;
            rounded.max(1).min(bar_width)
        } else {
            0
        };
        BarLayout {
            label,
            bar_width,
            fill_width,
            fill_fg: fill_color(self.context_percent),
        }
    }

    /// Handles animation tick messages (`Update`).
    pub fn update(&mut self, tick: &TickMsg) {
        if self.anim.running() {
            let before = self.compute_layout().visual_state();
            self.anim.tick();
            self.context_percent = self.anim_from + (self.anim_to - self.anim_from) * self.anim.value();
            if !self.anim.running() {
                self.context_percent = self.anim_to;
            }
            if before != self.compute_layout().visual_state() {
                tick.mark_dirty();
            }
        }
    }

    /// Renders the bar as a single line (`View`).
    pub fn view(&self) -> String {
        if self.width == 0 {
            return String::new();
        }
        let s = styles::current();
        let lay = self.compute_layout();
        const GRADIENT_LEN: usize = 5;
        let grad_width = GRADIENT_LEN.min(lay.fill_width);
        let solid_width = lay.fill_width - grad_width;
        let track_width = lay.bar_width - lay.fill_width;

        let track_fg = s.background;
        let base_fg = blend_color(track_fg, lay.fill_fg, 1.0 / (GRADIENT_LEN as f64 + 1.0));
        let bg = new_style().background(s.editor_bg);

        let mut out = String::new();
        if solid_width > 0 {
            out.push_str(
                &bg.clone()
                    .foreground(base_fg)
                    .render(&BLOCK_FILL.repeat(solid_width)),
            );
        }
        for i in 0..grad_width {
            let t = (i + 1) as f64 / (grad_width + 1) as f64;
            out.push_str(
                &bg.clone()
                    .foreground(blend_color(track_fg, lay.fill_fg, t))
                    .render(BLOCK_FILL),
            );
        }
        if track_width > 0 {
            out.push_str(
                &bg.foreground(track_fg)
                    .render(&BLOCK_FILL.repeat(track_width)),
            );
        }
        if !lay.label.is_empty() {
            out.push_str(
                &new_style()
                    .foreground(s.text_muted)
                    .render(&lay.label),
            );
        }
        out
    }
}

fn usage_percent(used: i64, limit: i64) -> f64 {
    if limit <= 0 {
        return 0.0;
    }
    (used as f64 / limit as f64).clamp(0.0, 1.0)
}

#[derive(Default)]
struct BarLayout {
    label: String,
    bar_width: usize,
    fill_width: usize,
    fill_fg: Color,
}

#[derive(PartialEq, Eq)]
struct VisualState {
    label: String,
    fill_width: usize,
    r: u8,
    g: u8,
    b: u8,
}

impl BarLayout {
    fn visual_state(&self) -> VisualState {
        let (r, g, b) = if self.fill_width > 0 && self.fill_fg != Color::NoColor {
            self.fill_fg.rgb()
        } else {
            (0, 0, 0)
        };
        VisualState {
            label: self.label.clone(),
            fill_width: self.fill_width,
            r,
            g,
            b,
        }
    }
}

pub(crate) fn fill_color(pct: f64) -> Color {
    let s = styles::current();
    if pct >= CRITICAL_THRESHOLD {
        blend_color(
            s.warning,
            s.error,
            (pct - CRITICAL_THRESHOLD) / (1.0 - CRITICAL_THRESHOLD),
        )
    } else if pct >= WARNING_THRESHOLD {
        blend_color(
            s.info,
            s.warning,
            (pct - WARNING_THRESHOLD) / (CRITICAL_THRESHOLD - WARNING_THRESHOLD),
        )
    } else {
        s.info
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    use crate::animation::{animationtest, TICK_RATE};
    use crate::ansi;

    // TestHoldAndRetargetFromDisplayedValue
    #[test]
    fn hold_and_retarget_from_displayed_value() {
        let runtime = Runtime::new();
        let mut m = Model::new(&runtime);
        m.set_width(40);
        m.set_context_usage_direct(20, 100);

        assert!(!m.set_context_usage(80, 100).is_none());
        m.context_percent = 0.45;
        assert!(m.view().contains("Context 45%"));

        // Retargeting mid-flight starts from the displayed fill; repeating target is a no-op.
        assert!(m.set_context_usage(10, 100).is_none());
        assert!((m.anim_from - 0.45).abs() < 0.001);
        assert!((m.anim_to - 0.10).abs() < 0.001);
        assert!(m.set_context_usage(10, 100).is_none());
        assert!((m.anim_from - 0.45).abs() < 0.001);

        // Hold stops animation, shows pending label, and preserves displayed fill as next origin.
        m.hold();
        assert!(!m.anim.running());
        assert_eq!(runtime.active_count(), 0);
        assert!(m.view().contains("Context —"));

        assert!(!m.set_context_usage(0, 100).is_none());
        assert!((m.anim_from - 0.45).abs() < 0.001);
        assert!(m.anim_to.abs() < 0.001);
        assert!(m.view().contains("Context 45%"));
        m.cancel();

        // Zero limit eases to empty; already empty track does not animate.
        m.set_context_usage_direct(45, 100);
        assert!(!m.set_context_usage(0, 0).is_none());
        assert!(m.anim_to.abs() < 0.001);
        assert!(m.view().contains("Context —"));
        m.cancel();

        m.set_context_usage_direct(0, 0);
        assert!(m.set_context_usage(0, 0).is_none());
        assert_eq!(runtime.active_count(), 0);
    }

    // TestDirectUpdateAndCancel
    #[test]
    fn direct_update_and_cancel() {
        let runtime = Runtime::new();
        let mut m = Model::new(&runtime);

        m.set_context_usage_direct(50, 100);
        assert!((m.context_percent - 0.5).abs() < 0.001);
        assert_eq!(runtime.active_count(), 0);

        let _ = m.set_context_usage(75, 100);
        assert_eq!(runtime.active_count(), 1);
        m.set_context_usage_direct(75, 100);
        assert!(
            m.anim.running(),
            "same target preserves an in-flight animation"
        );

        m.set_context_usage_direct(80, 100);
        assert!((m.context_percent - 0.8).abs() < 0.001);
        assert!(!m.anim.running());
        assert_eq!(runtime.active_count(), 0);

        m.cancel();
        m.set_context_usage_direct(-10, 100);
        assert_eq!(m.context_percent, 0.0);
        m.set_context_usage_direct(200, 100);
        assert_eq!(m.context_percent, 1.0);
    }

    // TestLabelAnimatesWithFill
    #[tokio::test]
    async fn label_animates_with_fill() {
        let (s, ar) = animationtest::new_clock(UNIX_EPOCH + Duration::from_secs(1));
        let mut m = Model::new(&ar);
        m.set_width(40);
        m.set_context_usage_direct(20, 100);
        assert_eq!(m.label(), "20%");

        let cmd = m.set_context_usage(80, 100);
        assert!(!cmd.is_none());
        assert_eq!(m.label(), "20%");

        s.advance(ANIM_DURATION / 4 - TICK_RATE);
        let msg = cmd.run().await.unwrap();
        let raw = *msg.downcast::<TickMsg>().unwrap();
        let (tick, ok) = ar.accept(raw);
        assert!(ok);
        m.update(&tick);
        assert_ne!(m.label(), "20%");
        assert_ne!(m.label(), "80%");
        assert!(m.view().contains(&format!("Context {}", m.label())));

        let cmd = ar.continue_();
        assert!(!cmd.is_none());
        s.advance(ANIM_DURATION);
        let msg = cmd.run().await.unwrap();
        let raw = *msg.downcast::<TickMsg>().unwrap();
        let (tick, ok) = ar.accept(raw);
        assert!(ok);
        m.update(&tick);
        assert_eq!(m.label(), "80%");
        assert!(m.view().contains("Context 80%"));
        assert_eq!(ar.active_count(), 0);
    }

    // TestViewLayoutAndLeadingCell
    #[test]
    fn view_layout_and_leading_cell() {
        let runtime = Runtime::new();
        let mut m = Model::new(&runtime);
        for (used, label) in [
            (5, " Context 5%"),
            (50, " Context 50%"),
            (100, " Context 100%"),
        ] {
            m.set_context_usage_direct(used, 100);
            for width in [1usize, 10, 13, 36] {
                m.set_width(width);
                let l = if label.len() > width { "" } else { label };
                let want = format!("{}{l}", BLOCK_FILL.repeat(width - l.len()));
                assert_eq!(
                    ansi::strip(&m.view()),
                    want,
                    "usage {used} at width {width}"
                );
            }
        }

        // Positive usage always fills at least the leading cell.
        m.set_width(20);
        m.set_context_usage_direct(1, 1000);
        let positive = m.view();
        m.set_context_usage_direct(0, 1000);
        let zero = m.view();
        assert_eq!(lipgloss::width(&zero), lipgloss::width(&positive));
        assert_eq!(
            ansi::strip(&positive).chars().next().map(|c| c.to_string()),
            Some(BLOCK_FILL.to_string())
        );
        assert_ne!(
            zero.split_once(BLOCK_FILL).map(|(a, _)| a),
            positive.split_once(BLOCK_FILL).map(|(a, _)| a)
        );
    }

    // TestFillColorAndThemeSwitch
    #[test]
    fn fill_color_and_theme_switch() {
        let _lock = styles::test_lock();
        let s = styles::current();
        assert_eq!(fill_color(0.2), s.info);
        assert_eq!(fill_color(CRITICAL_THRESHOLD), s.warning);
        assert_eq!(fill_color(1.0), s.error);

        let original = styles::current_theme();
        let runtime = Runtime::new();
        let mut m = Model::new(&runtime);
        m.set_width(48);
        m.set_context_usage_direct(50, 100);
        for reference in ["default-light", "nord", "default"] {
            let theme = styles::load_theme(reference).unwrap();
            styles::apply_theme(Some(theme));
            let warm = m.view();
            let (r, g, b) = styles::current().editor_bg.rgb();
            assert!(warm.contains(&format!("48;2;{r};{g};{b}m")));
            assert_eq!(lipgloss::width(&warm), 48);
        }
        styles::apply_theme(Some(original));
    }

    // TestUpdateMarksDirtyOnlyOnVisualChange
    #[tokio::test]
    async fn update_marks_dirty_only_on_visual_change() {
        let (s, ar) = animationtest::new_clock(UNIX_EPOCH + Duration::from_secs(1));
        let mut m = Model::new(&ar);
        m.set_width(40);
        m.set_context_usage_direct(10, 100);

        // A tiny change (10% -> 10.1%) keeps the same quantized fillWidth, label, and color.
        let cmd = m.set_context_usage(101, 1000);
        assert!(!cmd.is_none());
        s.advance_nanos(16_000_000 - TICK_RATE.as_nanos() as i128);
        let raw = *s.step().downcast::<TickMsg>().unwrap();
        let (tick, ok) = ar.accept(raw);
        assert!(ok);
        m.update(&tick);
        assert!(
            !tick.is_dirty(),
            "unchanged visual state must not mark tick dirty"
        );

        // A larger change (10% -> 80%) changes fillWidth, label, and color.
        let _ = m.set_context_usage(80, 100);
        let _ = ar.continue_();
        s.advance(ANIM_DURATION / 2 - TICK_RATE);
        let raw = *s.step().downcast::<TickMsg>().unwrap();
        let (tick, ok) = ar.accept(raw);
        assert!(ok);
        m.update(&tick);
        assert!(
            tick.is_dirty(),
            "changed visual state must mark tick dirty"
        );
    }
}
