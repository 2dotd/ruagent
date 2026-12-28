//! Port of `docker-agent/pkg/tui/components/notification/avoidance.go`:
//! lifts the notification stack clear of occupied input cells.

use std::sync::Arc;

use crate::animation::{ease_out_cubic, Runtime, TickMsg, Transition, SHORT_DURATION};
use crate::lipgloss::Rect;
use crate::tea::Cmd;

use super::{Manager, NotifBounds};

#[derive(Default)]
pub(crate) struct Avoidance {
    runtime: Option<Arc<Runtime>>,
    motion: Option<Transition>,
    occupied: Vec<Rect>,
    layout_revision: u64,
    pub(crate) lift: i32,
    from: i32,
    target: i32,
    clip_bottom: i32,
}

impl Manager {
    /// Moves the stack clear of occupied input cells in screen coordinates.
    /// Empty input restores the ordinary bottom-right placement.
    pub fn set_avoidance(&mut self, ar: Option<Arc<Runtime>>, cells: &[Rect]) -> Cmd {
        let bounds = self.item_bounds().to_vec();
        if bounds.is_empty() {
            self.reset_avoidance();
            return Cmd::none();
        }
        let same_runtime = match (&self.avoidance.runtime, &ar) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        if same_runtime
            && self.avoidance.layout_revision == self.layout.revision
            && self.avoidance.occupied == cells
        {
            return Cmd::none();
        }
        if !same_runtime {
            if let Some(m) = &mut self.avoidance.motion {
                m.cancel();
            }
            self.avoidance.runtime = ar.clone();
            self.avoidance.motion = ar.as_ref().map(|r| Transition::new(Arc::clone(r)));
            self.avoidance.target = self.avoidance.lift;
        }
        self.avoidance.layout_revision = self.layout.revision;
        self.avoidance.occupied.clear();
        self.avoidance.occupied.extend_from_slice(cells);

        let (target, clip_bottom) = self.avoidance_target(&bounds, cells);
        let clip_changed = self.avoidance.clip_bottom != clip_bottom;
        self.avoidance.clip_bottom = clip_bottom;

        if target == self.avoidance.target && self.avoidance.lift <= self.layout.top {
            if clip_changed {
                return self.refresh_avoidance_hover();
            }
            return Cmd::none();
        }

        self.avoidance.lift = self.avoidance.lift.min(self.layout.top);
        self.avoidance.from = self.avoidance.lift;
        self.avoidance.target = target;

        if ar.is_none() || self.avoidance.from == target {
            if let Some(m) = &mut self.avoidance.motion {
                m.cancel();
            }
            self.avoidance.lift = target;
            return self.refresh_avoidance_hover();
        }

        let start_cmd = self
            .avoidance
            .motion
            .as_mut()
            .map_or_else(Cmd::none, |m| m.start(SHORT_DURATION, Some(ease_out_cubic)));
        let hover_cmd = self.refresh_avoidance_hover();
        crate::tea::batch(vec![start_cmd, hover_cmd])
    }

    /// Releases movement work when the host stops displaying the stack.
    pub fn reset_avoidance(&mut self) {
        if let Some(m) = &mut self.avoidance.motion {
            m.cancel();
        }
        self.avoidance = Avoidance::default();
    }

    fn avoidance_target(&self, bounds: &[NotifBounds], cells: &[Rect]) -> (i32, i32) {
        if cells.is_empty() {
            return (0, self.height);
        }
        let mut lift = 0i32;
        let limit = self.layout.top;
        let screen = Rect::new(0, 0, self.width.max(0), self.height.max(0));
        loop {
            let mut next = lift;
            let mut bottom = self.height;
            for b in bounds {
                let row = b.row + self.layout.lift;
                let rect = Rect::new(b.col, row - lift, b.col + b.width, row + b.height - lift);
                for cell in cells {
                    let cell = cell.intersect(screen);
                    if rect.overlaps(cell) {
                        next = next.max(row + b.height - cell.min_y);
                        bottom = bottom.min(cell.min_y);
                    }
                }
            }
            if lift == limit || next == lift {
                return (lift, bottom);
            }
            lift = next.min(limit);
        }
    }

    pub(crate) fn tick_avoidance(&mut self, msg: &TickMsg) -> Cmd {
        let Some(m) = &mut self.avoidance.motion else {
            return Cmd::none();
        };
        if !m.running() {
            return Cmd::none();
        }
        m.tick();
        let lift = m.lerp(self.avoidance.from as i64, self.avoidance.target as i64) as i32;
        if lift == self.avoidance.lift {
            return Cmd::none();
        }
        self.avoidance.lift = lift;
        msg.mark_dirty();
        self.refresh_avoidance_hover()
    }

    fn refresh_avoidance_hover(&mut self) -> Cmd {
        if self.mouse_known {
            return self.handle_mouse_motion(self.mouse_x, self.mouse_y);
        }
        Cmd::none()
    }

    pub(crate) fn clip_overflow(&self) -> Option<i32> {
        let a = &self.avoidance;
        if a.lift == a.target && !a.occupied.is_empty() && a.clip_bottom < self.height {
            Some(a.clip_bottom)
        } else {
            None
        }
    }
}
