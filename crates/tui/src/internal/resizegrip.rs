//! Port of `docker-agent/pkg/tui/internal/resizegrip/grip.go`.

use std::sync::Arc;

use crate::animation::{Runtime, Subscription, TickMsg, FAST_DURATION};
use crate::lipgloss::{Color, Style};
use crate::styles::{self, color_to_rgb, rgb_to_color};
use crate::tea::Cmd;

fn fade_duration_secs() -> f64 {
    FAST_DURATION.as_secs_f64()
}

/// Fades edge hover and direct handle hover independently (`Reveal`).
#[derive(Default)]
pub struct Reveal {
    sub: Option<Subscription>,
    animated: bool,
    pub(crate) edge: f64,
    pub(crate) handle: f64,
    edge_target: f64,
    handle_target: f64,
    dragging: bool,
    generation: u64,
}

impl Reveal {
    pub fn new(ar: &Arc<Runtime>) -> Self {
        Self {
            sub: Some(Runtime::subscribe(ar)),
            animated: true,
            ..Default::default()
        }
    }

    /// Lets the pointer fast path detect immediate visual changes (`Generation`).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn set(&mut self, edge: bool, handle: bool, dragging: bool) -> Cmd {
        self.edge_target = if edge { 1.0 } else { 0.0 };
        self.handle_target = if edge && handle { 1.0 } else { 0.0 };
        if self.dragging != dragging {
            self.dragging = dragging;
            self.generation += 1;
        }
        if dragging {
            self.edge_target = 1.0;
            self.handle_target = 0.0;
        }
        if dragging || !self.animated {
            if self.edge != self.edge_target || self.handle != self.handle_target {
                self.edge = self.edge_target;
                self.handle = self.handle_target;
                self.generation += 1;
            }
            if let Some(sub) = self.sub.as_mut() {
                sub.stop();
            }
            return Cmd::none();
        }
        if self.edge == self.edge_target && self.handle == self.handle_target {
            if let Some(sub) = self.sub.as_mut() {
                sub.stop();
            }
            return Cmd::none();
        }
        self.sub
            .as_mut()
            .map_or_else(Cmd::none, |sub| sub.start())
    }

    pub fn reset(&mut self) {
        if self.edge != 0.0 || self.handle != 0.0 || self.dragging {
            self.generation += 1;
        }
        self.edge = 0.0;
        self.handle = 0.0;
        self.edge_target = 0.0;
        self.handle_target = 0.0;
        self.dragging = false;
        if let Some(sub) = self.sub.as_mut() {
            sub.stop();
        }
    }

    pub fn tick(&mut self, tick: &TickMsg) {
        let Some(sub) = self.sub.as_ref() else {
            return;
        };
        if !sub.is_active() {
            return;
        }
        let (before, after) = tick.elapsed_bounds();
        let delta = (after.saturating_sub(before)).as_secs_f64() / fade_duration_secs();
        let edge = step(self.edge, self.edge_target, delta);
        let handle = step(self.handle, self.handle_target, delta);
        if edge != self.edge || handle != self.handle {
            self.edge = edge;
            self.handle = handle;
            self.generation += 1;
            tick.mark_dirty();
        }
        if edge == self.edge_target && handle == self.handle_target {
            if let Some(sub) = self.sub.as_mut() {
                sub.stop();
            }
        }
    }

    /// Draws `count` copies of a one-cell grip glyph (`Render`).
    pub fn render(&self, glyph: &str, count: usize) -> String {
        if !self.dragging && self.edge == 0.0 {
            return " ".repeat(count);
        }
        let s = styles::current();
        self.render_over(
            &glyph.repeat(count),
            s.background,
            s.resize_handle_style.get_foreground(),
        )
    }

    /// Reveals the grip over a persistent divider (`RenderOnSeparator`).
    pub fn render_on_separator(&self, scrollbar_opacity: f64) -> (String, String) {
        let s = styles::current();
        let background = blend(s.separator, s.background, scrollbar_opacity);
        let rule = if scrollbar_opacity < 1.0 {
            s.resize_handle_style.clone().foreground(background).render("│")
        } else {
            " ".to_string()
        };
        if self.edge == 0.0 && !self.dragging {
            return (rule.clone(), rule);
        }
        let near = blend(s.resize_handle_style.get_foreground(), s.text_primary, 0.30);
        let grip = self.render_over("│", background, near);
        (rule, grip)
    }

    fn render_over(&self, segment: &str, background: Color, near: Color) -> String {
        let s = styles::current();
        if self.dragging {
            return darkened_style(&s).render(segment);
        }
        if self.handle == 1.0 && self.edge == 1.0 {
            return s.resize_handle_hover_style.render(segment);
        }
        let fg = blend(near, s.resize_handle_hover_style.get_foreground(), self.handle);
        s.resize_handle_style
            .clone()
            .foreground(blend(background, fg, self.edge))
            .render(segment)
    }
}

fn step(value: f64, target: f64, delta: f64) -> f64 {
    if (target - value).abs() <= delta + 1e-12 {
        target
    } else if target >= value {
        value + delta
    } else {
        value - delta
    }
}

fn darkened_style(s: &styles::Styles) -> Style {
    let (r, g, b) = color_to_rgb(s.resize_handle_style.get_foreground());
    s.resize_handle_style
        .clone()
        .foreground(rgb_to_color(r * 0.7, g * 0.7, b * 0.7))
}

fn blend(from: Color, to: Color, amount: f64) -> Color {
    if amount == 0.0 {
        return from;
    }
    if amount == 1.0 {
        return to;
    }
    let (r, g, b) = color_to_rgb(from);
    let (tr, tg, tb) = color_to_rgb(to);
    rgb_to_color(
        r + (tr - r) * amount,
        g + (tg - g) * amount,
        b + (tb - b) * amount,
    )
}

/// Gives the centered compact grip range within an existing hit area (`Segment`).
pub fn segment(size: usize, length: usize) -> (usize, usize) {
    let length = size.min(length);
    let start = (size - length) / 2;
    (start, start + length)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use crate::animation::Scheduler;

    struct TestScheduler {
        now: Mutex<SystemTime>,
    }

    impl Scheduler for TestScheduler {
        fn now(&self) -> SystemTime {
            *self.now.lock().unwrap()
        }
        fn tick(
            &self,
            d: Duration,
            make_msg: Arc<dyn Fn(SystemTime) -> crate::tea::Msg + Send + Sync>,
        ) -> Cmd {
            let mut g = self.now.lock().unwrap();
            *g += d;
            let t = *g;
            drop(g);
            Cmd::from_fn(move || Some(make_msg(t)))
        }
    }

    // TestIndependentHoverFades
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // serializes theme readers; single-threaded test runtime
    async fn independent_hover_fades() {
        let _g = styles::test_lock();
        let sched = Arc::new(TestScheduler {
            now: Mutex::new(UNIX_EPOCH + Duration::from_secs(1)),
        });
        let ar = Runtime::with_scheduler(sched);
        let mut r = Reveal::new(&ar);
        let rest = r.render("│", 1);
        assert_eq!(rest, " ");
        assert_eq!(r.render("─", 8), "        ");

        async fn advance(ar: &Runtime, r: &mut Reveal, cmd: Cmd) -> Cmd {
            assert!(!cmd.is_none(), "expected tick cmd");
            let msg = cmd.run().await.expect("expected tick msg");
            let raw = *msg.downcast::<TickMsg>().expect("expected TickMsg");
            let (tick, ok) = ar.accept(raw);
            assert!(ok, "expected accepted tick");
            r.tick(&tick);
            assert!(tick.is_dirty());
            ar.continue_()
        }

        async fn settle(ar: &Runtime, r: &mut Reveal, mut cmd: Cmd) {
            for i in 0.. {
                if cmd.is_none() {
                    break;
                }
                assert!(i < 3, "fade must settle in three ticks");
                assert_eq!(ar.active_count(), 1);
                cmd = advance(ar, r, cmd).await;
            }
            assert!(!ar.has_active());
        }

        let c = r.set(true, false, false);
        settle(&ar, &mut r, c).await;
        assert_eq!(r.edge, 1.0);
        assert_eq!(r.handle, 0.0);
        let edge = r.render("│", 1);
        assert_ne!(rest, edge);

        let c = r.set(true, true, false);
        let cmd = advance(&ar, &mut r, c).await;
        assert!(r.handle > 0.0 && r.handle < 1.0);
        assert_eq!(r.edge, 1.0);
        assert!(
            r.set(true, false, false).is_none(),
            "reversing does not start a second tick chain"
        );
        settle(&ar, &mut r, cmd).await;
        assert_eq!(r.render("│", 1), edge);

        let c = r.set(true, true, false);
        settle(&ar, &mut r, c).await;
        assert_eq!(
            r.render("│", 1),
            styles::current().resize_handle_hover_style.render("│")
        );
        let c = r.set(false, false, false);
        let cmd = advance(&ar, &mut r, c).await;
        assert!(r.edge > 0.0 && r.edge < 1.0);
        settle(&ar, &mut r, cmd).await;
        assert_eq!(r.render("│", 1), rest);
        assert_eq!(r.render("─", 8), "        ");
    }

    // TestDragPinsActiveStyleWithoutTicking
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // serializes theme readers; single-threaded test runtime
    async fn drag_pins_active_style_without_ticking() {
        let _g = styles::test_lock();
        let sched = Arc::new(TestScheduler {
            now: Mutex::new(UNIX_EPOCH + Duration::from_secs(1)),
        });
        let ar = Runtime::with_scheduler(sched);
        let mut r = Reveal::new(&ar);
        let pending = r.set(true, true, false);
        assert!(!pending.is_none());
        assert!(r.set(false, false, true).is_none());
        let s = styles::current();
        assert_eq!(r.render("│", 1), darkened_style(&s).render("│"));
        assert_eq!(ar.active_count(), 0);
        let raw = *pending.run().await.unwrap().downcast::<TickMsg>().unwrap();
        let (_, ok) = ar.accept(raw);
        assert!(!ok, "capture stops a pending reveal");
        let release = r.set(false, false, false);
        assert!(!release.is_none());
        assert!(r.edge > 0.0);
        r.reset();
        assert_eq!(ar.active_count(), 0);
        assert_eq!(r.edge, 0.0);
    }

    // TestSidebarNearHoverBrightness
    #[test]
    fn sidebar_near_hover_brightness() {
        let _g = styles::test_lock();
        let mut r = Reveal::default();
        r.set(true, false, false);
        let s = styles::current();
        let base = &s.resize_handle_style;
        let want = base
            .clone()
            .foreground(blend(base.get_foreground(), s.text_primary, 0.30));
        let (_, grip) = r.render_on_separator(0.0);
        assert_eq!(grip, want.render("│"));
        assert_eq!(r.render("─", 1), base.render("─"));
    }
}
