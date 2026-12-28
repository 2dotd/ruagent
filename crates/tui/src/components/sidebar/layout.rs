//! Port of `docker-agent/pkg/tui/components/sidebar/layout.go`.

use crate::components::scrollbar;

pub(crate) const TREE_PREFIX_WIDTH: usize = 2;
pub(crate) const AGENT_MARKER_WIDTH: usize = 2;
pub(crate) const AGENT_SHORTCUT_WIDTH: usize = 2;
pub(crate) const ROW_GLYPH_ONLY_MIN_WIDTH: usize = 22;
pub(crate) const STAR_CLICK_WIDTH: usize = 2;
pub(crate) const VERTICAL_STAR_Y: i32 = 2;
pub(crate) const MIN_GAP: usize = 2;
pub(crate) const DEFAULT_SECTION_GAP: usize = 2;

/// Default sidebar width in vertical mode.
pub const DEFAULT_WIDTH: usize = 40;
/// Minimum sidebar width before auto-collapsing.
pub const MIN_WIDTH: usize = 20;
/// Maximum sidebar width as a percentage of window width.
pub const MAX_WIDTH_PERCENT: f64 = 0.5;

/// Spacing and sizing parameters for the sidebar (in terminal columns).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutConfig {
    pub padding_left: usize,
    pub padding_right: usize,
    pub scrollbar_gap: usize,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self::default_layout_config()
    }
}

impl LayoutConfig {
    pub fn default_layout_config() -> Self {
        Self {
            padding_left: 1,
            padding_right: 0,
            scrollbar_gap: 1,
        }
    }

    pub fn compute(&self, outer_width: usize, scrollbar_visible: bool) -> Metrics {
        let mut content_width = outer_width.saturating_sub(self.padding_left + self.padding_right);
        if scrollbar_visible {
            content_width = content_width.saturating_sub(scrollbar::WIDTH + self.scrollbar_gap);
        }
        Metrics {
            outer_width,
            content_width: content_width.max(1),
            scrollbar_visible,
            config: *self,
        }
    }
}

/// Computed layout metrics for a given render pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metrics {
    pub outer_width: usize,
    pub content_width: usize,
    pub scrollbar_visible: bool,
    config: LayoutConfig,
}

impl Metrics {
    pub fn padding_left(&self) -> usize {
        self.config.padding_left
    }

    pub fn padding_right(&self) -> usize {
        self.config.padding_right
    }

    pub fn scrollbar_gap(&self) -> usize {
        self.config.scrollbar_gap
    }
}
