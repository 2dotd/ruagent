//! Port of `docker-agent/pkg/tui/components/tabbar/tabbar.go`:
//! horizontal session tab bar with drag-and-drop, scroll arrows, and hover.

mod button_hover;
mod tab;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use crate::animation::{ease_out_cubic, HoverFade, Runtime, Transition};
use crate::ansi;
use crate::bubbles::key::{self, Binding};
use crate::core::{cmd_handler, get_keys};
use crate::lipgloss;
use crate::messages::{CloseTabMsg, ReorderTabMsg, SpawnSessionMsg, SwitchTabMsg, TabInfo};
use crate::styles;
use crate::tea::{
    self, Cmd, KeyPressMsg, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg, Msg,
};

use button_hover::{TabButton, BUTTON_HOVER_DURATION, BUTTON_PULSE_DURATION};
use tab::{render_tab, DragRole, CLOSE_BUTTON_TEXT, DEFAULT_MAX_TITLE_LEN};

const TAB_BAR_HEIGHT: usize = 1;
const FALLBACK_WIDTH: usize = 200;
const SCROLL_ARROW_WIDTH: usize = 2;
const SCROLL_LEFT_TEXT: &str = "◀ ";
const SCROLL_RIGHT_TEXT: &str = " ▶";
const PLUS_BUTTON_WIDTH: usize = 3;
const PLUS_BUTTON_TEXT: &str = " + ";
const NO_TAB: isize = -1;
const DROP_INDICATOR: &str = "┃";
const DRAG_THRESHOLD: isize = 3;
const DROP_INDICATOR_WIDTH: usize = 1;

#[derive(Debug, Clone)]
struct ClickZone {
    start_x: usize,
    end_x: usize,
    tab_idx: isize,
    is_plus: bool,
    is_close: bool,
    is_scroll_left: bool,
    is_scroll_right: bool,
}

#[derive(Debug, Clone, Copy)]
struct DragState {
    active: bool,
    drag_idx: usize,
    drop_idx: isize,
    start_x: isize,
}

impl DragState {
    fn is_no_op(&self) -> bool {
        self.drop_idx == NO_TAB
            || self.drop_idx == self.drag_idx as isize
            || self.drop_idx == self.drag_idx as isize + 1
    }
}

#[derive(Debug, Clone, Copy)]
struct TabBound {
    start: usize,
    end: usize,
}

/// Key bindings for the tab bar.
#[derive(Debug, Clone)]
pub struct KeyMap {
    pub new_tab: Binding,
    pub next_tab: Binding,
    pub prev_tab: Binding,
    pub close_tab: Binding,
}

impl Default for KeyMap {
    fn default() -> Self {
        Self {
            new_tab: Binding::new()
                .with_keys(&["ctrl+t"])
                .with_help("Ctrl+t", "new tab"),
            next_tab: Binding::new()
                .with_keys(&["ctrl+n"])
                .with_help("Ctrl+n", "next tab"),
            prev_tab: Binding::new()
                .with_keys(&["ctrl+p"])
                .with_help("Ctrl+p", "prev tab"),
            close_tab: get_keys().close_tab,
        }
    }
}

/// Renders a horizontal bar of session tabs with click and keyboard support.
pub struct TabBar {
    ar: Arc<Runtime>,
    tabs: Vec<TabInfo>,
    active_idx: usize,
    width: usize,
    key_map: KeyMap,

    scroll_offset: usize,
    zones: Vec<ClickZone>,
    drag_bounds: Vec<TabBound>,

    max_title_len: usize,
    hide_single: bool,
    can_spawn: bool,

    last_ensured_idx: isize,

    drag: DragState,
    pub(crate) button_hover: HoverFade<TabButton>,
    hovered_button: TabButton,
    pub(crate) plus_pulse: Transition,

    visual_generation: u64,
}

impl TabBar {
    pub fn new(ar: Arc<Runtime>, max_title_len: usize) -> Self {
        let max_title_len = if max_title_len == 0 {
            DEFAULT_MAX_TITLE_LEN
        } else {
            max_title_len
        };
        Self {
            button_hover: HoverFade::new(
                Some(Arc::clone(&ar)),
                BUTTON_HOVER_DURATION,
                Some(ease_out_cubic),
            ),
            plus_pulse: Transition::new(Arc::clone(&ar)),
            ar,
            tabs: Vec::new(),
            active_idx: 0,
            width: FALLBACK_WIDTH,
            key_map: KeyMap::default(),
            scroll_offset: 0,
            zones: Vec::new(),
            drag_bounds: Vec::new(),
            max_title_len,
            hide_single: false,
            can_spawn: true,
            last_ensured_idx: NO_TAB,
            drag: DragState {
                active: false,
                drag_idx: 0,
                drop_idx: NO_TAB,
                start_x: 0,
            },
            hovered_button: TabButton::default(),
            visual_generation: 0,
        }
    }

    pub fn set_can_spawn(&mut self, can_spawn: bool) {
        if self.can_spawn == can_spawn {
            return;
        }
        self.can_spawn = can_spawn;
        self.reset_pointer_geometry();
        self.visual_generation += 1;
    }

    fn can_close_tab(&self) -> bool {
        self.tabs.len() > 1 || self.can_spawn
    }

    pub fn can_close_tab_with_key(&self) -> bool {
        self.tabs.len() > 1
    }

    pub fn set_width(&mut self, width: usize) {
        if self.width != width {
            self.width = width;
            self.reset_pointer_geometry();
        }
    }

    pub fn set_max_title_length(&mut self, max_title_len: usize) {
        self.max_title_len = if max_title_len == 0 {
            DEFAULT_MAX_TITLE_LEN
        } else {
            max_title_len
        };
        self.last_ensured_idx = NO_TAB;
        self.reset_pointer_geometry();
        self.clamp_scroll();
    }

    pub fn set_tabs(&mut self, tabs: Vec<TabInfo>, active_idx: usize) {
        if !same_tab_order(&self.tabs, &tabs) {
            self.reset_pointer_geometry();
        }
        if active_idx != self.active_idx {
            self.last_ensured_idx = NO_TAB;
        }
        self.tabs = tabs;
        self.active_idx = active_idx;
        self.clamp_scroll();
    }

    fn reset_pointer_geometry(&mut self) {
        self.clear_hover();
        self.zones.clear();
        self.drag_bounds.clear();
        self.drag = DragState {
            active: false,
            drag_idx: 0,
            drop_idx: NO_TAB,
            start_x: 0,
        };
    }

    pub fn set_hide_single(&mut self, hide: bool) {
        if hide != self.hide_single {
            self.hide_single = hide;
            self.reset_pointer_geometry();
            if self.height() == 0 {
                self.cancel_hover();
            }
        }
    }

    pub fn height(&self) -> usize {
        if self.tabs.is_empty() || (self.hide_single && self.tabs.len() == 1) {
            0
        } else {
            TAB_BAR_HEIGHT
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.active
    }

    pub fn visual_generation(&self) -> u64 {
        self.visual_generation
    }

    pub fn bindings(&self) -> Vec<Binding> {
        vec![
            self.key_map.new_tab.clone(),
            get_keys().close_tab,
            Binding::new()
                .with_keys(&["ctrl+p", "ctrl+n"])
                .with_help("Ctrl+p/n", "prev/next tab"),
        ]
    }

    pub fn update(&mut self, msg: Msg) -> Cmd {
        if let Some(m) = msg.downcast_ref::<KeyPressMsg>() {
            if key::matches(m, &[&self.key_map.new_tab]) {
                return cmd_handler(SpawnSessionMsg {
                    working_dir: String::new(),
                });
            }
            if key::matches(m, &[&self.key_map.next_tab]) {
                if self.tabs.len() <= 1 {
                    return Cmd::none();
                }
                let next_idx = (self.active_idx + 1) % self.tabs.len();
                return cmd_handler(SwitchTabMsg {
                    session_id: self.tabs[next_idx].session_id.clone(),
                });
            }
            if key::matches(m, &[&self.key_map.prev_tab]) {
                if self.tabs.len() <= 1 {
                    return Cmd::none();
                }
                let prev_idx = if self.active_idx == 0 {
                    self.tabs.len() - 1
                } else {
                    self.active_idx - 1
                };
                return cmd_handler(SwitchTabMsg {
                    session_id: self.tabs[prev_idx].session_id.clone(),
                });
            }
            if key::matches(m, &[&get_keys().close_tab]) {
                if !self.can_close_tab_with_key() {
                    return Cmd::none();
                }
                return cmd_handler(CloseTabMsg {
                    session_id: self.tabs[self.active_idx].session_id.clone(),
                });
            }
            return Cmd::none();
        }
        if let Some(m) = msg.downcast_ref::<MouseClickMsg>() {
            let x = m.0.x as isize;
            if m.0.button == MouseButton::Left {
                let mut cmd = self.update_hover(x);
                if self.hovered_button.plus {
                    self.visual_generation += 1;
                    let pulse_cmd = self
                        .plus_pulse
                        .start(BUTTON_PULSE_DURATION, Some(ease_out_cubic));
                    cmd = tea::batch(vec![cmd, pulse_cmd]);
                }
                return tea::batch(vec![cmd, self.handle_left_click_down(x)]);
            }
            if m.0.button == MouseButton::Middle {
                return self.handle_middle_click(x);
            }
            return self.handle_click(x);
        }
        if let Some(m) = msg.downcast_ref::<MouseMotionMsg>() {
            return self.handle_mouse_motion(m.0.x as isize);
        }
        if let Some(m) = msg.downcast_ref::<MouseReleaseMsg>() {
            return self.handle_mouse_release(m.0.x as isize);
        }
        Cmd::none()
    }

    fn handle_left_click_down(&mut self, x: isize) -> Cmd {
        if x >= 0 {
            let ux = x as usize;
            for z in &self.zones {
                if ux < z.start_x || ux >= z.end_x {
                    continue;
                }
                if self.tabs.len() > 1
                    && z.tab_idx >= 0
                    && (z.tab_idx as usize) < self.tabs.len()
                    && !z.is_close
                {
                    let idx = z.tab_idx as usize;
                    self.cancel_hover();
                    self.drag = DragState {
                        active: true,
                        drag_idx: idx,
                        drop_idx: NO_TAB,
                        start_x: x,
                    };
                    self.visual_generation += 1;
                    return Cmd::none();
                }
                break;
            }
        }
        self.handle_click(x)
    }

    fn handle_mouse_motion(&mut self, x: isize) -> Cmd {
        if !self.drag.active {
            return Cmd::none();
        }
        let before_visual_drop = if self.drag.is_no_op() {
            NO_TAB
        } else {
            self.drag.drop_idx
        };
        let next = self.drop_index_for_x(x);
        self.drag.drop_idx = next;
        let after_visual_drop = if self.drag.is_no_op() {
            NO_TAB
        } else {
            next
        };
        if after_visual_drop != before_visual_drop {
            self.visual_generation += 1;
        }
        Cmd::none()
    }

    fn handle_mouse_release(&mut self, x: isize) -> Cmd {
        if !self.drag.active {
            return Cmd::none();
        }
        let from = self.drag.drag_idx;
        let to = self.drag.drop_idx;
        let start_x = self.drag.start_x;
        let noop = self.drag.is_no_op();
        self.drag = DragState {
            active: false,
            drag_idx: 0,
            drop_idx: NO_TAB,
            start_x: 0,
        };
        self.visual_generation += 1;

        if noop {
            if (x - start_x).abs() < DRAG_THRESHOLD {
                return self.handle_click(x);
            }
            return Cmd::none();
        }
        let to = to as usize;
        let final_to = if to > from { to - 1 } else { to };
        cmd_handler(ReorderTabMsg {
            from_idx: from,
            to_idx: final_to,
        })
    }

    fn drop_index_for_x(&self, x: isize) -> isize {
        for (i, b) in self.drag_bounds.iter().enumerate() {
            let tab_idx = self.scroll_offset + i;
            let mid = ((b.start + b.end) / 2) as isize;
            if x < mid {
                return tab_idx as isize;
            }
        }
        if !self.tabs.is_empty() {
            return (self.scroll_offset + self.drag_bounds.len()) as isize;
        }
        NO_TAB
    }

    fn handle_middle_click(&self, x: isize) -> Cmd {
        if !self.can_close_tab() || x < 0 {
            return Cmd::none();
        }
        let ux = x as usize;
        for z in &self.zones {
            if ux < z.start_x || ux >= z.end_x {
                continue;
            }
            if z.tab_idx >= 0 && (z.tab_idx as usize) < self.tabs.len() {
                return cmd_handler(CloseTabMsg {
                    session_id: self.tabs[z.tab_idx as usize].session_id.clone(),
                });
            }
            return Cmd::none();
        }
        Cmd::none()
    }

    fn handle_click(&mut self, x: isize) -> Cmd {
        if x < 0 {
            return Cmd::none();
        }
        let ux = x as usize;
        for z in &self.zones {
            if ux < z.start_x || ux >= z.end_x {
                continue;
            }
            if z.is_scroll_left {
                self.scroll_offset = self.scroll_offset.saturating_sub(1);
                return Cmd::none();
            }
            if z.is_scroll_right {
                if !self.tabs.is_empty() {
                    self.scroll_offset = (self.scroll_offset + 1).min(self.tabs.len() - 1);
                }
                return Cmd::none();
            }
            if z.is_plus && self.can_spawn {
                return cmd_handler(SpawnSessionMsg {
                    working_dir: String::new(),
                });
            }
            if z.is_close
                && self.can_close_tab()
                && z.tab_idx >= 0
                && (z.tab_idx as usize) < self.tabs.len()
            {
                return cmd_handler(CloseTabMsg {
                    session_id: self.tabs[z.tab_idx as usize].session_id.clone(),
                });
            }
            if z.tab_idx >= 0
                && (z.tab_idx as usize) < self.tabs.len()
                && z.tab_idx as usize != self.active_idx
            {
                return cmd_handler(SwitchTabMsg {
                    session_id: self.tabs[z.tab_idx as usize].session_id.clone(),
                });
            }
            return Cmd::none();
        }
        Cmd::none()
    }

    pub fn view(&mut self) -> String {
        self.zones.clear();
        if self.height() == 0 || self.width == 0 {
            return String::new();
        }

        let avail_width = self.width;
        let plus_reserve = if self.can_spawn {
            if avail_width < PLUS_BUTTON_WIDTH {
                self.zones.push(ClickZone {
                    start_x: 0,
                    end_x: avail_width,
                    tab_idx: NO_TAB,
                    is_plus: true,
                    is_close: false,
                    is_scroll_left: false,
                    is_scroll_right: false,
                });
                return self
                    .plus_style()
                    .render(&format!("+{}", " ".repeat(avail_width - 1)));
            }
            PLUS_BUTTON_WIDTH
        } else {
            0
        };

        let show_close = self.can_close_tab();
        let now = self.ar.now();
        let mut all_tabs = Vec::with_capacity(self.tabs.len());
        let mut total_width = 0usize;
        for (i, info) in self.tabs.iter().enumerate() {
            let role = if self.drag.active {
                if i == self.drag.drag_idx {
                    DragRole::Source
                } else {
                    DragRole::Bystander
                }
            } else {
                DragRole::None
            };
            let hover = self.hover_fraction(&TabButton {
                session_id: info.session_id.clone(),
                plus: false,
            });
            let t = render_tab(info, self.max_title_len, role, now, hover, show_close);
            total_width += t.width();
            all_tabs.push(t);
        }
        total_width += plus_reserve;

        let needs_scroll = total_width > avail_width;
        if !needs_scroll {
            self.scroll_offset = 0;
        } else if self.active_idx as isize != self.last_ensured_idx {
            self.ensure_active_visible(&all_tabs, avail_width);
            self.last_ensured_idx = self.active_idx as isize;
        }

        let st = styles::current();
        let chrome_fg = styles::muted_contrast_fg(st.background);
        let arrow_style = lipgloss::new_style().foreground(chrome_fg);
        let attn_arrow_style = lipgloss::new_style()
            .foreground(styles::ensure_contrast(st.warning, st.background))
            .bold(true);

        let mut line = String::new();
        let mut cursor = 0usize;

        if needs_scroll
            && self.scroll_offset > 0
            && avail_width >= plus_reserve + SCROLL_ARROW_WIDTH
        {
            let style = if self.has_attention_in_range(0, self.scroll_offset) {
                &attn_arrow_style
            } else {
                &arrow_style
            };
            line.push_str(&style.render(SCROLL_LEFT_TEXT));
            self.zones.push(ClickZone {
                start_x: cursor,
                end_x: cursor + SCROLL_ARROW_WIDTH,
                tab_idx: NO_TAB,
                is_plus: false,
                is_close: false,
                is_scroll_left: true,
                is_scroll_right: false,
            });
            cursor += SCROLL_ARROW_WIDTH;
        }

        let mut drop_line = String::new();
        let mut visual_drop = NO_TAB;
        if self.drag.active && !self.drag.is_no_op() {
            let drop_fg = styles::ensure_contrast(st.tab_accent_fg, st.background);
            drop_line = lipgloss::new_style().foreground(drop_fg).render(DROP_INDICATOR);
            visual_drop = self.drag.drop_idx;
        }

        self.drag_bounds.clear();
        let mut stable_cursor = cursor;
        let mut last_visible_idx: isize = self.scroll_offset as isize - 1;

        for (i, tab) in all_tabs.iter().enumerate().skip(self.scroll_offset) {
            let tab_w = tab.width();
            let mut right_reserve = plus_reserve;
            if needs_scroll
                && i + 1 < all_tabs.len()
                && avail_width.saturating_sub(cursor) >= plus_reserve + SCROLL_ARROW_WIDTH
            {
                right_reserve += SCROLL_ARROW_WIDTH;
            }
            let extra = if visual_drop >= 0 && i >= visual_drop as usize {
                DROP_INDICATOR_WIDTH
            } else {
                0
            };
            let budget = avail_width as isize - cursor as isize - extra as isize - right_reserve as isize;
            if budget <= 0 || (tab_w > budget as usize && i > self.scroll_offset) {
                break;
            }
            let budget = budget as usize;

            self.drag_bounds.push(TabBound {
                start: stable_cursor,
                end: stable_cursor + tab_w,
            });
            stable_cursor += tab_w;

            if visual_drop == i as isize {
                line.push_str(&drop_line);
                cursor += DROP_INDICATOR_WIDTH;
            }

            let text = ansi::truncate(tab.view(), budget, "");
            let end = cursor + ansi::string_width(&text);
            let mut main_end = end.min(cursor + tab.main_zone_end());
            if show_close && end.saturating_sub(main_end) >= lipgloss::width(CLOSE_BUTTON_TEXT) {
                self.zones.push(ClickZone {
                    start_x: main_end,
                    end_x: end,
                    tab_idx: i as isize,
                    is_plus: false,
                    is_close: true,
                    is_scroll_left: false,
                    is_scroll_right: false,
                });
            } else {
                main_end = end;
            }
            self.zones.push(ClickZone {
                start_x: cursor,
                end_x: main_end,
                tab_idx: i as isize,
                is_plus: false,
                is_close: false,
                is_scroll_left: false,
                is_scroll_right: false,
            });

            line.push_str(&text);
            cursor = end;
            last_visible_idx = i as isize;
        }

        if visual_drop == last_visible_idx + 1
            && cursor + DROP_INDICATOR_WIDTH + plus_reserve <= avail_width
        {
            line.push_str(&drop_line);
            cursor += DROP_INDICATOR_WIDTH;
        }

        if needs_scroll
            && (last_visible_idx + 1) < all_tabs.len() as isize
            && cursor + SCROLL_ARROW_WIDTH + plus_reserve <= avail_width
        {
            let style = if self.has_attention_in_range((last_visible_idx + 1) as usize, self.tabs.len())
            {
                &attn_arrow_style
            } else {
                &arrow_style
            };
            line.push_str(&style.render(SCROLL_RIGHT_TEXT));
            self.zones.push(ClickZone {
                start_x: cursor,
                end_x: cursor + SCROLL_ARROW_WIDTH,
                tab_idx: NO_TAB,
                is_plus: false,
                is_close: false,
                is_scroll_left: false,
                is_scroll_right: true,
            });
            cursor += SCROLL_ARROW_WIDTH;
        }

        if self.can_spawn {
            line.push_str(&self.plus_style().render(PLUS_BUTTON_TEXT));
            self.zones.push(ClickZone {
                start_x: cursor,
                end_x: cursor + PLUS_BUTTON_WIDTH,
                tab_idx: NO_TAB,
                is_plus: true,
                is_close: false,
                is_scroll_left: false,
                is_scroll_right: false,
            });
        }

        line
    }

    fn ensure_active_visible(&mut self, tabs: &[tab::Tab], avail_width: usize) {
        if self.active_idx < self.scroll_offset {
            self.scroll_offset = self.active_idx;
        }
        while self.scroll_offset < self.active_idx {
            let mut used_width = if self.scroll_offset > 0 {
                SCROLL_ARROW_WIDTH
            } else {
                0
            };
            let mut fits = false;
            for (i, tab) in tabs.iter().enumerate().skip(self.scroll_offset) {
                used_width += tab.width();
                if i == self.active_idx {
                    let mut right_reserve = PLUS_BUTTON_WIDTH;
                    if i + 1 < tabs.len() {
                        right_reserve += SCROLL_ARROW_WIDTH;
                    }
                    if used_width + right_reserve <= avail_width {
                        fits = true;
                    }
                    break;
                }
            }
            if fits {
                break;
            }
            self.scroll_offset += 1;
        }
    }

    fn has_attention_in_range(&self, start: usize, end: usize) -> bool {
        let end = end.min(self.tabs.len());
        self.tabs[start.min(end)..end]
            .iter()
            .any(|t| t.needs_attention)
    }

    fn clamp_scroll(&mut self) {
        if self.scroll_offset >= self.tabs.len() {
            self.scroll_offset = self.tabs.len().saturating_sub(1);
        }
        if self.active_idx < self.scroll_offset {
            self.scroll_offset = self.active_idx;
        }
    }
}

fn same_tab_order(old: &[TabInfo], next: &[TabInfo]) -> bool {
    old.len() == next.len()
        && old
            .iter()
            .zip(next.iter())
            .all(|(a, b)| a.session_id == b.session_id)
}
