//! Port of `docker-agent/pkg/tui/page/chat/hittest.go`.

use crate::components::sidebar::ClickResult;
use crate::styles;

use super::chat::{ChatPage, Page, SidebarLayout, SidebarLayoutMode, TOGGLE_COLUMN_WIDTH};

/// Identifies what UI element is at a screen coordinate (`MouseTarget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MouseTarget {
    #[default]
    None,
    Messages,
    Sidebar,
    SidebarToggle,
    SidebarResizeHandle,
    SidebarStar,
    SidebarTitle,
    SidebarWorkingDir,
    SidebarAgent,
    SidebarPlan,
    SidebarPlanBrowser,
    SidebarPlanRefresh,
    SidebarUsageContext,
    SidebarUsage,
}

/// Resolves screen coordinates to UI targets (`HitTest`).
pub struct HitTest<'a> {
    page: &'a mut ChatPage,
    pub agent_name: String,
    pub plan_name: String,
}

impl<'a> HitTest<'a> {
    pub fn new(page: &'a mut dyn Page) -> Option<Self> {
        page.as_chat_page_mut().map(|p| Self {
            page: p,
            agent_name: String::new(),
            plan_name: String::new(),
        })
    }

    pub(crate) fn from_page(page: &'a mut ChatPage) -> Self {
        Self {
            page,
            agent_name: String::new(),
            plan_name: String::new(),
        }
    }

    /// Returns the UI element at screen coordinates (x, y) (`At`).
    pub fn at(&mut self, x: i32, y: i32) -> MouseTarget {
        self.agent_name.clear();
        self.plan_name.clear();
        if self.page.sidebar_hidden() {
            return MouseTarget::Messages;
        }
        let sl = self.page.compute_sidebar_layout();

        if self.is_on_sidebar_toggle_glyph(x, y, &sl) {
            return MouseTarget::SidebarToggle;
        }

        if self.is_on_sidebar_resize_handle(x, y, &sl) {
            return MouseTarget::SidebarResizeHandle;
        }

        let adjusted_x = x - styles::APP_PADDING as i32;
        if sl.mode == SidebarLayoutMode::Vertical && sl.is_in_sidebar(adjusted_x) {
            return self
                .sidebar_click_target(x, y)
                .unwrap_or(MouseTarget::Sidebar);
        }
        if sl.is_in_band(y) {
            return self
                .sidebar_click_target(x, y)
                .unwrap_or(MouseTarget::Sidebar);
        }

        MouseTarget::Messages
    }

    fn is_on_sidebar_toggle_glyph(&self, x: i32, y: i32, sl: &SidebarLayout) -> bool {
        if !sl.show_toggle() {
            return false;
        }

        let adjusted_x = x - styles::APP_PADDING as i32;

        if sl.mode == SidebarLayoutMode::Vertical {
            let mut handle_y = 0i32;
            if sl.chat_height > 2 {
                handle_y = 1;
            }
            return adjusted_x >= sl.handle_x as i32
                && adjusted_x < (sl.handle_x + TOGGLE_COLUMN_WIDTH) as i32
                && y == handle_y;
        }

        // In collapsed mode, the toggle glyph is at the far right of the header row.
        y == sl.band_y()
            && adjusted_x >= sl.inner_width as i32 - 2
            && adjusted_x < sl.inner_width as i32
    }

    fn is_on_sidebar_resize_handle(&self, x: i32, y: i32, sl: &SidebarLayout) -> bool {
        if sl.mode != SidebarLayoutMode::Vertical {
            return false;
        }
        if self.is_on_sidebar_toggle_glyph(x, y, sl) {
            return false;
        }
        let adjusted_x = x - styles::APP_PADDING as i32;
        sl.is_on_handle(adjusted_x) && y >= 0 && y < sl.chat_height as i32
    }

    fn sidebar_click_target(&mut self, x: i32, y: i32) -> Option<MouseTarget> {
        let (click_type, name) = self.page.handle_sidebar_click_type(x, y);
        match click_type {
            ClickResult::Star => Some(MouseTarget::SidebarStar),
            ClickResult::Title => Some(MouseTarget::SidebarTitle),
            ClickResult::WorkingDir => Some(MouseTarget::SidebarWorkingDir),
            ClickResult::Agent => {
                self.agent_name = name;
                Some(MouseTarget::SidebarAgent)
            }
            ClickResult::Plan => {
                self.plan_name = name;
                Some(MouseTarget::SidebarPlan)
            }
            ClickResult::PlanBrowser => Some(MouseTarget::SidebarPlanBrowser),
            ClickResult::PlanRefresh => Some(MouseTarget::SidebarPlanRefresh),
            ClickResult::UsageContext => Some(MouseTarget::SidebarUsageContext),
            ClickResult::Usage => Some(MouseTarget::SidebarUsage),
            ClickResult::None => None,
        }
    }
}
