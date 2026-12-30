//! Port of `docker-agent/pkg/tui/page/chat/banner.go`.

use std::time::{Duration, SystemTime};

use crate::animation::linear;
use crate::banner::{self as tuibanner, Canvas, Point, Snow};
use crate::lipgloss::Rect;
use crate::styles;
use crate::tea::Cmd;

use super::chat::{ChatPage, Page, SidebarLayout};

const BANNER_CLICK_COOLDOWN: Duration = Duration::from_millis(120);

/// Enables or disables seasonal snowfall on the startup wordmark (`SyncBannerSnow`).
pub fn sync_banner_snow(page: &mut dyn Page, now: SystemTime) -> Cmd {
    let Some(p) = page.as_chat_page_mut() else {
        return Cmd::none();
    };
    let on = p.banner_snow_enabled && !p.lean_mode && tuibanner::season_for_system_time(now);
    if on {
        let sl = p.compute_sidebar_layout_immut();
        if p.banner_visible(&sl) {
            return p.banner_snow_motion.start();
        }
    }
    p.banner_snow_motion.stop();
    p.banner_snow = Snow::default();
    Cmd::none()
}

/// Like [`sync_banner_snow`], stopping the snow when the page is not on
/// screen (Go `SyncBannerSnow(page, onScreen)`).
pub fn sync_banner_snow_enabled(page: &mut dyn Page, now: SystemTime, on_screen: bool) -> Cmd {
    if on_screen {
        return sync_banner_snow(page, now);
    }
    if let Some(p) = page.as_chat_page_mut() {
        p.banner_snow_motion.stop();
    }
    Cmd::none()
}

/// Clears pointer-driven wordmark and snow motion when leaving the pane (`LeaveBanner`).
pub fn leave_banner(page: &mut dyn Page) -> Cmd {
    let Some(p) = page.as_chat_page_mut() else {
        return Cmd::none();
    };
    p.leave_banner()
}

/// Cancels any active banner transition, flock, or snow state (`ResetBanner`).
pub fn reset_banner(page: &mut dyn Page) {
    let Some(p) = page.as_chat_page_mut() else {
        return;
    };
    p.cancel_banner();
}

/// Forwards pointer coordinates and clicks to the banner flock and snow (`PointBanner`).
pub fn point_banner(page: &mut dyn Page, x: i32, y: i32, click: bool) -> Cmd {
    let Some(p) = page.as_chat_page_mut() else {
        return Cmd::none();
    };
    let sl = p.compute_sidebar_layout_immut();
    let Some((ox, oy, visible)) = p.banner_offset(&sl) else {
        return p.leave_banner();
    };
    if !visible {
        return p.leave_banner();
    }

    let mut cmd = Cmd::none();
    if p.banner_snow_enabled && p.banner_snow_motion.is_active() {
        let (rx, ry) = (
            x - styles::APP_PADDING as i32 - sl.chat_start_x as i32,
            y - sl.band_height() as i32,
        );
        p.banner_snow.point(
            rx,
            ry,
            Point::new(sl.chat_width as i32, sl.chat_height as i32),
        );
    }
    if !p.banner_interactive {
        return cmd;
    }

    let lx = (x - ox) as f64;
    let ly = (y - oy) as f64;
    let left = ((sl.chat_width - tuibanner::WIDTH) / 2) as f64;
    let right = left + tuibanner::WIDTH as f64;
    let inside = lx >= left && lx < right && ly >= 0.0 && ly < tuibanner::HEIGHT as f64;
    if !inside
        && !p
            .banner_flock
            .near(lx, ly, p.banner_progress(), sl.chat_width)
    {
        if p.banner_flock.leave() {
            cmd = p.banner_motion.start();
        }
        return cmd;
    }

    let now = p.ar.now();
    let click = click && now.saturating_sub(p.last_banner_click) >= BANNER_CLICK_COOLDOWN;
    if click {
        p.last_banner_click = now;
    }
    p.banner_flock
        .point(lx, ly, click, p.banner_progress(), sl.chat_width);
    if p.banner_flock.displaced() {
        cmd = p.banner_motion.start();
    }
    cmd
}

/// Composites displaced banner dots and snow over a rendered chat frame (`CompositeBanner`).
pub fn composite_banner(page: &dyn Page, frame: &str, masks: &[Rect]) -> String {
    let Some(p) = page.as_chat_page() else {
        return frame.to_string();
    };
    let sl = p.compute_sidebar_layout_immut();
    let Some((ox, oy, visible)) = p.banner_offset(&sl) else {
        return frame.to_string();
    };
    if !visible {
        return frame.to_string();
    }

    let displaced = p.banner_flock.displaced();
    let snowing = p.banner_snow_enabled && p.banner_snow_motion.is_active();
    if !displaced && !snowing {
        return frame.to_string();
    }

    let chat_x = styles::APP_PADDING as i32 + sl.chat_start_x as i32;
    let chat_y = sl.band_height() as i32;
    let viewport = Rect::new(
        chat_x,
        chat_y,
        chat_x + sl.chat_width as i32,
        chat_y + sl.chat_height as i32,
    );
    let mut c = Canvas::new(frame, viewport, masks.to_vec());
    let origin = Point::new(ox, oy);
    let progress = p.banner_progress();

    if displaced {
        p.banner_flock
            .paint(&mut c, progress, sl.chat_width, origin);
    }
    if snowing {
        let left = ((sl.chat_width - tuibanner::WIDTH) / 2) as i32;
        let wordmark_x = ox + left;
        let behind = Rect::new(
            wordmark_x,
            oy,
            wordmark_x + tuibanner::WIDTH as i32,
            oy + tuibanner::HEIGHT as i32,
        );
        p.banner_snow.paint(&mut c, viewport, behind);
    }
    c.render()
}

impl ChatPage {
    pub(crate) fn banner_progress(&self) -> f64 {
        if self.banner_transition.running() {
            self.banner_transition.progress()
        } else {
            1.0
        }
    }

    pub(crate) fn banner_offset(&self, sl: &SidebarLayout) -> Option<(i32, i32, bool)> {
        if !self.banner_visible(sl) {
            return None;
        }
        let ox = styles::APP_PADDING as i32 + sl.chat_start_x as i32;
        let oy = sl.band_height() as i32 + ((sl.chat_height - tuibanner::HEIGHT) / 2) as i32;
        Some((ox, oy, true))
    }

    pub(crate) fn advance_snow(&mut self, delta: Duration) {
        let sl = self.compute_sidebar_layout();
        let Some((ox, oy, visible)) = self.banner_offset(&sl) else {
            self.banner_snow_motion.stop();
            self.banner_snow = Snow::default();
            return;
        };
        if !visible {
            self.banner_snow_motion.stop();
            self.banner_snow = Snow::default();
            return;
        }
        let origin = Point::new(
            ox - styles::APP_PADDING as i32 - sl.chat_start_x as i32,
            oy - sl.band_height() as i32,
        );
        let obstacles = self
            .banner_flock
            .dots(self.banner_progress(), sl.chat_width, origin);
        let size = Point::new(sl.chat_width as i32, sl.chat_height as i32);
        self.banner_snow.advance(delta, size, Some(&obstacles));
    }

    pub(crate) fn leave_banner(&mut self) -> Cmd {
        self.banner_snow.leave();
        if self.banner_flock.leave() {
            return self.banner_motion.start();
        }
        Cmd::none()
    }

    pub(crate) fn cancel_banner(&mut self) {
        self.banner_transition.cancel();
        self.banner_motion.stop();
        self.banner_snow_motion.stop();
        self.banner_flock = Default::default();
        self.banner_snow = Snow::default();
    }

    pub(crate) fn start_banner_transition(&mut self) -> Cmd {
        self.banner_transition
            .start(Duration::from_secs(2), Some(linear))
    }
}
