//! Port of `docker-agent/pkg/tui/components/tabbar/tab.go`.

use std::time::Duration;

use crate::animation::TAB_BUSY;
use crate::lipgloss::{self, Color};
use crate::messages::TabInfo;
use crate::styles;

use super::button_hover::button_style;

pub(crate) const DEFAULT_MAX_TITLE_LEN: usize = 20;
const DEFAULT_TAB_TITLE: &str = "New Session";
pub(crate) const CLOSE_BUTTON_TEXT: &str = " ×";
const ACCENT_BAR: &str = "▎";
const ATTENTION_INDICATOR: &str = "! ";
const DRAG_SOURCE_COLOR_BOOST: f64 = 0.4;
const DRAG_BYSTANDER_DIM_AMOUNT: f64 = 0.65;

/// A single rendered tab in the tab bar.
#[derive(Debug, Clone)]
pub struct Tab {
    pub(crate) view: String,
    pub(crate) main_zone_end: usize,
    pub(crate) width: usize,
}

impl Tab {
    pub fn view(&self) -> &str {
        &self.view
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn main_zone_end(&self) -> usize {
        self.main_zone_end
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DragRole {
    None,
    Source,
    Bystander,
}

pub(crate) fn render_tab(
    info: &TabInfo,
    max_title_len: usize,
    role: DragRole,
    elapsed: Duration,
    close_hover: f64,
    show_close: bool,
) -> Tab {
    let st = styles::current();
    let mut title = if info.title.is_empty() {
        DEFAULT_TAB_TITLE.to_string()
    } else {
        info.title.clone()
    };
    let char_count = title.chars().count();
    if char_count > max_title_len {
        let mut truncated: String = title.chars().take(max_title_len.saturating_sub(1)).collect();
        truncated.push('…');
        title = truncated;
    }

    let (bg_color, mut fg_color, mut bar_color): (Color, Color, Color) = if info.is_active {
        (st.tab_active_bg, st.tab_active_fg, st.tab_border)
    } else {
        (st.background, st.tab_inactive_fg, st.tab_inactive_fg)
    };

    if role == DragRole::Source && !info.is_active {
        fg_color = styles::blend_color(fg_color, st.tab_active_fg, DRAG_SOURCE_COLOR_BOOST);
        bar_color = styles::blend_color(bar_color, st.tab_border, DRAG_SOURCE_COLOR_BOOST);
    }

    let mut close_fg = styles::muted_contrast_fg(bg_color);

    if role == DragRole::Bystander {
        fg_color = styles::blend_color(fg_color, bg_color, DRAG_BYSTANDER_DIM_AMOUNT);
        bar_color = styles::blend_color(bar_color, bg_color, DRAG_BYSTANDER_DIM_AMOUNT);
        close_fg = styles::blend_color(close_fg, bg_color, DRAG_BYSTANDER_DIM_AMOUNT);
    }

    let pad = lipgloss::new_style().background(bg_color);
    let bar = lipgloss::new_style()
        .foreground(bar_color)
        .background(bg_color)
        .render(ACCENT_BAR);

    let mut title_st = lipgloss::new_style()
        .foreground(fg_color)
        .background(bg_color);
    if info.is_active {
        title_st = title_st.bold(true);
    }

    let mut content = bar;
    if info.needs_attention {
        let mut attn_fg = styles::ensure_contrast(st.warning, bg_color);
        if role == DragRole::Bystander {
            attn_fg = styles::blend_color(attn_fg, bg_color, DRAG_BYSTANDER_DIM_AMOUNT);
        }
        content.push_str(
            &lipgloss::new_style()
                .foreground(attn_fg)
                .background(bg_color)
                .bold(true)
                .render(ATTENTION_INDICATOR),
        );
    } else if info.is_running {
        let mut run_fg = styles::ensure_contrast(st.tab_accent_fg, bg_color);
        if role == DragRole::Bystander {
            run_fg = styles::blend_color(run_fg, bg_color, DRAG_BYSTANDER_DIM_AMOUNT);
        }
        let frame = TAB_BUSY.frame_at(elapsed);
        content.push_str(
            &lipgloss::new_style()
                .foreground(run_fg)
                .background(bg_color)
                .render(&format!("{frame} ")),
        );
    } else {
        content.push_str(&pad.render(" "));
    }
    content.push_str(&title_st.render(&title));

    let mut main_end = lipgloss::width(&content);
    if show_close {
        content.push_str(
            &button_style(&st, bg_color, close_fg, close_hover, 0.0)
                .render(&format!("{CLOSE_BUTTON_TEXT} ")),
        );
    } else {
        content.push_str(&pad.render(" "));
        main_end = lipgloss::width(&content);
    }

    let width = lipgloss::width(&content);
    Tab {
        view: content,
        main_zone_end: main_end,
        width,
    }
}
