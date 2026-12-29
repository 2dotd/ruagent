//! Port of `docker-agent/pkg/tui/page/chat/sidebar_grip.go`.

use crate::components::sidebar::SIDEBAR_MIN_WIDTH;
use crate::core::layout::Sizeable;
use crate::internal::resizegrip;
use crate::lipgloss::Rect;
use crate::styles;
use crate::tea::Cmd;

use super::chat::{ChatPage, Page, SidebarLayout, SidebarLayoutMode, TOGGLE_COLUMN_WIDTH};
use super::hittest::{HitTest, MouseTarget};

const GRIP_LENGTH: usize = 5;
const EDGE_PROXIMITY_COLS: i32 = 1;
pub(crate) const DRAG_THRESHOLD: i32 = 3;

/// Reports whether the sidebar resize handle is currently being dragged (`IsResizingSidebar`).
pub fn is_resizing_sidebar(page: &dyn Page) -> bool {
    page.as_chat_page().is_some_and(|p| p.is_dragging_sidebar)
}

/// Returns the sidebar/divider region masked from inline images while dragging (`SidebarDragImageMask`).
pub fn sidebar_drag_image_mask(page: &dyn Page) -> Option<Rect> {
    let p = page.as_chat_page()?;
    if !p.is_dragging_sidebar {
        return None;
    }
    let sl = p.compute_sidebar_layout_immut();
    if sl.mode != SidebarLayoutMode::Vertical {
        return None;
    }
    let pad = styles::APP_PADDING as i32;
    let (x0, x1) = if sl.sidebar_on_left {
        (0, pad + sl.handle_x as i32 + TOGGLE_COLUMN_WIDTH as i32)
    } else {
        (pad + sl.handle_x as i32, p.width as i32)
    };
    Some(Rect::new(x0, 0, x1, sl.chat_height as i32))
}

/// Fades out the sidebar grip hover highlight (`ClearSidebarGripHover`).
pub fn clear_sidebar_grip_hover(page: &mut dyn Page) -> Cmd {
    let Some(p) = page.as_chat_page_mut() else {
        return Cmd::none();
    };
    p.set_sidebar_grip(false, false)
}

/// Immediately cancels any drag and hides the grip (`ResetSidebarGrip`).
pub fn reset_sidebar_grip(page: &mut dyn Page) {
    let Some(p) = page.as_chat_page_mut() else {
        return;
    };
    p.is_dragging_sidebar = false;
    p.sidebar_grip.reset();
}

/// Aborts an in-progress sidebar resize drag and restores the original width (`CancelSidebarDrag`).
pub fn cancel_sidebar_drag(page: &mut dyn Page) -> Cmd {
    let Some(p) = page.as_chat_page_mut() else {
        return Cmd::none();
    };
    p.cancel_sidebar_drag()
}

impl ChatPage {
    pub(crate) fn cancel_sidebar_drag(&mut self) -> Cmd {
        if !self.is_dragging_sidebar {
            return Cmd::none();
        }
        let restore = self.sidebar_drag_start_width;
        self.finish_sidebar_drag(restore)
    }

    pub(crate) fn start_sidebar_drag(&mut self, x: i32) {
        self.is_dragging_sidebar = true;
        self.sidebar_drag_start_x = x;
        self.sidebar_drag_width = self.sidebar.get_preferred_width();
        self.sidebar_drag_start_width = self.sidebar_drag_width;
        self.sidebar_drag_moved = false;
        self.sidebar_grip.set(true, false, true);
    }

    pub(crate) fn sidebar_drop_width(&self, x: i32, sl: &SidebarLayout) -> i32 {
        let drag_delta = x - self.sidebar_drag_start_x;
        if sl.sidebar_on_left {
            self.sidebar_drag_start_width as i32 + drag_delta
        } else {
            self.sidebar_drag_start_width as i32 - drag_delta
        }
    }

    pub(crate) fn finish_sidebar_drag(&mut self, drop_width: usize) -> Cmd {
        self.is_dragging_sidebar = false;
        let mut cmd = Cmd::none();
        if self.sidebar_drag_moved {
            self.sidebar.set_preferred_width(drop_width);
            cmd = self.set_size(self.width, self.height);
        }
        self.sidebar_drag_moved = false;
        let grip_cmd = self.sidebar_grip.set(false, false, false);
        crate::tea::batch(vec![cmd, grip_cmd])
    }

    pub(crate) fn clipped_chat_columns(&self) -> usize {
        if !self.is_dragging_sidebar || self.applied_layout.mode != SidebarLayoutMode::Vertical {
            return 0;
        }
        self.applied_layout
            .chat_width
            .saturating_sub(self.compute_sidebar_layout_immut().chat_width)
    }

    pub(crate) fn set_sidebar_grip(&mut self, edge: bool, handle: bool) -> Cmd {
        self.sidebar_grip
            .set(edge, handle, self.is_dragging_sidebar)
    }

    pub(crate) fn update_sidebar_grip(&mut self, x: i32, y: i32) -> Cmd {
        let sl = self.compute_sidebar_layout();
        if sl.mode != SidebarLayoutMode::Vertical || y < 0 || y >= sl.chat_height as i32 {
            return self.set_sidebar_grip(false, false);
        }
        let target = HitTest::from_page(self).at(x, y);
        let handle = target == MouseTarget::SidebarResizeHandle;
        let adjusted_x = x - styles::APP_PADDING as i32;
        let near_edge = (adjusted_x - sl.handle_x as i32).abs() <= EDGE_PROXIMITY_COLS;
        self.set_sidebar_grip(near_edge || handle, handle)
    }

    pub(crate) fn render_sidebar_handle(&self, height: usize) -> String {
        let sl = self.compute_sidebar_layout_immut();
        let show_toggle = sl.show_toggle();
        let toggle_row = if height > 2 { 1 } else { 0 };
        let (grip_start, grip_end) = resizegrip::segment(height, GRIP_LENGTH);
        let (rule, grip) = self
            .sidebar_grip
            .render_on_separator(self.messages.scrollbar_opacity());
        let mut lines = Vec::with_capacity(height);
        for row in 0..height {
            if show_toggle && row == toggle_row {
                let glyph = if sl.sidebar_on_left { "«" } else { "»" };
                lines.push(styles::current().muted_style.render(glyph));
                continue;
            }
            if row >= grip_start && row < grip_end {
                lines.push(grip.clone());
                continue;
            }
            lines.push(rule.clone());
        }
        lines.join("\n")
    }

    pub(crate) fn sidebar_min_width() -> usize {
        SIDEBAR_MIN_WIDTH
    }
}
