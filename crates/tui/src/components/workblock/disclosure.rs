//! Port of `docker-agent/pkg/tui/components/workblock/disclosure.go`.

use std::sync::Arc;
use std::time::Duration;

use crate::animation::{ease_out_cubic, Runtime, TickMsg, Transition};
use crate::tea::Cmd;

pub(crate) struct Disclosure {
    motion: Transition,
    expanded: bool,
    user_set: bool,
    from: f64,
    visible: f64,
}

impl Disclosure {
    pub(crate) fn new(ar: &Arc<Runtime>) -> Self {
        Self {
            motion: Transition::new(Arc::clone(ar)),
            expanded: false,
            user_set: false,
            from: 0.0,
            visible: 0.0,
        }
    }

    #[allow(dead_code)] // mirrors Go's inter-agent Expanded accessor
    pub(crate) fn expanded(&self) -> bool {
        self.expanded
    }

    pub(crate) fn needs_tick(&self) -> bool {
        self.motion.running()
    }

    pub(crate) fn visible(&self) -> bool {
        self.visible > 0.0
    }

    pub(crate) fn toggle(&mut self) -> Cmd {
        self.user_set = true;
        self.from = self.visible;
        self.expanded = !self.expanded;
        self.motion
            .start(Duration::from_millis(140), Some(ease_out_cubic))
    }

    #[allow(dead_code)] // mirrors Go's inter-agent SetDefault hook
    pub(crate) fn set_default(&mut self, expanded: bool) -> bool {
        if self.user_set || self.expanded == expanded {
            return false;
        }
        self.expanded = expanded;
        self.settle();
        true
    }

    pub(crate) fn tick(&mut self, tick: &TickMsg) {
        if !self.motion.running() {
            return;
        }
        self.motion.tick();
        let target = if self.expanded { 1.0 } else { 0.0 };
        self.visible = self.from + (target - self.from) * self.motion.value();
        tick.mark_dirty();
    }

    pub(crate) fn settle(&mut self) {
        self.motion.cancel();
        self.visible = if self.expanded { 1.0 } else { 0.0 };
    }

    pub(crate) fn reveal(&self, body: &str) -> String {
        if self.visible <= 0.0 || body.is_empty() {
            return String::new();
        }
        let lines: Vec<&str> = body.split('\n').collect();
        let rows = ((lines.len() as f64) * self.visible + 0.5) as usize;
        let rows = rows.min(lines.len());
        if rows == 0 {
            return String::new();
        }
        lines[..rows].join("\n")
    }
}
