//! Port of `docker-agent/pkg/tui/components/notification` (`notification.go`
//! and `avoidance.go`): bottom-right stacked toast notifications with hover
//! pause/copy/close controls and avoidance around occupied input cells.

mod avoidance;
#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use unicode_width::UnicodeWidthChar;

use crate::animation::TickMsg;
use crate::ansi;
use crate::lipgloss::{self, Layer, Position, Rect, Style};
use crate::styles::{self, Theme};
use crate::tea::{self, Cmd, Msg, WindowSizeMsg};

use avoidance::Avoidance;

const DEFAULT_DURATION: Duration = Duration::from_secs(10);
const NOTIFICATION_PADDING: i32 = 2;
const MAX_NOTIFICATION_WIDTH: usize = 80;
const CLOSE_GLYPH: &str = "✕";
const CLOSE_INSET: usize = 1;
const HOVER_LABEL: &str = "click to copy";
const COPIED_LABEL: &str = "copied!";
const CLOSE_LABEL: &str = "dismiss";

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Notification severity/style variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Type {
    #[default]
    Success,
    Warning,
    Info,
    Error,
}

impl Type {
    fn style(self, st: &styles::Styles) -> Style {
        match self {
            Type::Error => st.notification_error_style.clone(),
            Type::Warning => st.notification_warning_style.clone(),
            Type::Info => st.notification_info_style.clone(),
            Type::Success => st.notification_style.clone(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ShowMsg {
    pub text: String,
    pub kind: Type,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct HideMsg {
    /// If 0, hides all notifications.
    pub id: u64,
}

/// Sent when the user explicitly dismisses a notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DismissMsg {
    pub id: u64,
}

/// Sent by a notification timer. `generation` prevents stale timers from
/// hiding notifications after hover pause/restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AutoHideMsg {
    pub id: u64,
    pub generation: u64,
}

pub fn success_cmd(text: impl Into<String>) -> Cmd {
    Cmd::msg(ShowMsg {
        text: text.into(),
        kind: Type::Success,
    })
}

pub fn warning_cmd(text: impl Into<String>) -> Cmd {
    Cmd::msg(ShowMsg {
        text: text.into(),
        kind: Type::Warning,
    })
}

pub fn info_cmd(text: impl Into<String>) -> Cmd {
    Cmd::msg(ShowMsg {
        text: text.into(),
        kind: Type::Info,
    })
}

pub fn error_cmd(text: impl Into<String>) -> Cmd {
    Cmd::msg(ShowMsg {
        text: text.into(),
        kind: Type::Error,
    })
}

#[derive(Debug, Clone)]
pub(crate) struct NotificationItem {
    pub id: u64,
    pub text: String,
    pub kind: Type,
    pub timer_gen: u64,
}

impl NotificationItem {
    fn render(
        &self,
        st: &styles::Styles,
        max_width: usize,
        close_hovered: bool,
        body_hovered: bool,
        copied: bool,
    ) -> String {
        let style = self.kind.style(st);
        let mut rendered = if lipgloss::width(&self.text) > max_width {
            style.clone().width(max_width).render(&self.text)
        } else {
            style.render(&self.text)
        };

        rendered = overlay_close_button(&rendered, st, &style, close_hovered);

        if body_hovered || copied || close_hovered {
            let label = if close_hovered {
                CLOSE_LABEL
            } else if copied {
                COPIED_LABEL
            } else {
                HOVER_LABEL
            };
            rendered = overlay_top_border_text(&rendered, st, &style, label);
        }

        rendered
    }
}

#[derive(Debug, Clone)]
pub(crate) struct NotifBounds {
    pub id: u64,
    pub row: i32,
    pub col: i32,
    pub width: i32,
    pub height: i32,
    pub text: String,
    pub kind: Type,
    pub view: String,
}

#[derive(Debug, Default)]
pub(crate) struct StackLayout {
    pub theme: Option<Arc<Theme>>,
    pub bounds: Vec<NotifBounds>,
    pub lift: i32,
    pub top: i32,
    pub revision: u64,
}

/// Manages stacked notifications in the bottom-right corner of the screen.
pub struct Manager {
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) items: Vec<NotificationItem>,
    pub(crate) hovered_id: u64,
    pub(crate) close_hovered_id: u64,
    pub(crate) copied_id: u64,
    pub(crate) auto_hide_duration: Duration,
    pub(crate) avoidance: Avoidance,
    pub(crate) layout: StackLayout,
    pub(crate) mouse_x: i32,
    pub(crate) mouse_y: i32,
    pub(crate) mouse_known: bool,
}

impl Default for Manager {
    fn default() -> Self {
        Self::new()
    }
}

fn make_timer_cmd(id: u64, generation: u64, duration: Duration) -> Cmd {
    tea::tick(duration, move |_| tea::msg(AutoHideMsg { id, generation }))
}

impl Manager {
    pub fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            items: Vec::new(),
            hovered_id: 0,
            close_hovered_id: 0,
            copied_id: 0,
            auto_hide_duration: DEFAULT_DURATION,
            avoidance: Avoidance::default(),
            layout: StackLayout::default(),
            mouse_x: 0,
            mouse_y: 0,
            mouse_known: false,
        }
    }

    pub fn set_size(&mut self, width: i32, height: i32) {
        if self.width != width || self.height != height {
            self.width = width;
            self.height = height;
            self.layout.theme = None;
        }
    }

    pub fn update(&mut self, msg: Msg) -> Cmd {
        let count = self.items.len();
        let mut cmd = Cmd::none();

        if let Some(m) = msg.downcast_ref::<WindowSizeMsg>() {
            self.set_size(m.width as i32, m.height as i32);
        } else if let Some(m) = msg.downcast_ref::<ShowMsg>() {
            cmd = self.handle_show(m);
        } else if let Some(m) = msg.downcast_ref::<AutoHideMsg>() {
            self.handle_auto_hide(*m);
        } else if let Some(m) = msg.downcast_ref::<HideMsg>() {
            self.handle_hide(*m);
        } else if let Some(m) = msg.downcast_ref::<DismissMsg>() {
            self.remove_by_id(m.id);
        } else if let Some(m) = msg.downcast_ref::<TickMsg>() {
            cmd = self.tick_avoidance(m);
        }

        if self.items.len() != count {
            self.layout.theme = None;
            if !self.open() {
                self.layout.bounds.clear();
                self.reset_avoidance();
            }
        }
        cmd
    }

    fn handle_show(&mut self, msg: &ShowMsg) -> Cmd {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let mut kind = msg.kind;
        if kind == Type::Success && !msg.text.is_empty() {
            let lower = msg.text.to_lowercase();
            if lower.contains("failed") || lower.contains("error") {
                kind = Type::Error;
            }
        }
        let item = NotificationItem {
            id,
            text: msg.text.clone(),
            kind,
            timer_gen: 0,
        };
        self.items.insert(0, item);
        make_timer_cmd(id, 0, self.auto_hide_duration)
    }

    fn handle_auto_hide(&mut self, msg: AutoHideMsg) {
        let mut removed = Vec::new();
        self.items.retain(|item| {
            if item.id == msg.id && item.timer_gen == msg.generation {
                removed.push(item.id);
                false
            } else {
                true
            }
        });
        for id in removed {
            self.clear_item_state(id);
        }
    }

    fn handle_hide(&mut self, msg: HideMsg) {
        if msg.id == 0 {
            self.items.clear();
            self.clear_all_state();
            return;
        }
        self.remove_by_id(msg.id);
    }

    fn remove_by_id(&mut self, id: u64) {
        if let Some(idx) = self.find_item_index(id) {
            self.clear_item_state(id);
            self.items.remove(idx);
        }
    }

    fn clear_all_state(&mut self) {
        self.hovered_id = 0;
        self.close_hovered_id = 0;
        self.copied_id = 0;
    }

    fn clear_item_state(&mut self, id: u64) {
        if self.hovered_id == id {
            self.hovered_id = 0;
        }
        if self.close_hovered_id == id {
            self.close_hovered_id = 0;
        }
        if self.copied_id == id {
            self.copied_id = 0;
        }
    }

    pub fn mark_copied(&mut self, id: u64) {
        self.copied_id = id;
    }

    fn max_width(&self) -> usize {
        if self.width > 0 {
            let avail = (self.width - NOTIFICATION_PADDING * 2).max(1) as usize;
            MAX_NOTIFICATION_WIDTH.min(avail)
        } else {
            MAX_NOTIFICATION_WIDTH
        }
    }

    pub fn view(&self) -> String {
        if self.items.is_empty() {
            return String::new();
        }
        let st = styles::current();
        let mw = self.max_width();
        let views: Vec<String> = self
            .items
            .iter()
            .rev()
            .map(|item| {
                item.render(
                    &st,
                    mw,
                    self.close_hovered_id == item.id,
                    self.hovered_id == item.id,
                    self.copied_id == item.id,
                )
            })
            .collect();
        let refs: Vec<&str> = views.iter().map(String::as_str).collect();
        lipgloss::join_vertical(Position::Right, &refs)
    }

    pub fn get_layers(&mut self) -> Vec<Layer> {
        let visible = self.visible_items();
        if visible.is_empty() {
            return Vec::new();
        }
        let st = styles::current();
        let mw = self.max_width();
        let mut layers = Vec::with_capacity(visible.len());
        for (b, vis) in visible {
            let mut view = if self.close_hovered_id == b.id
                || self.hovered_id == b.id
                || self.copied_id == b.id
            {
                let item = NotificationItem {
                    id: b.id,
                    text: b.text.clone(),
                    kind: b.kind,
                    timer_gen: 0,
                };
                item.render(
                    &st,
                    mw,
                    self.close_hovered_id == b.id,
                    self.hovered_id == b.id,
                    self.copied_id == b.id,
                )
            } else {
                b.view
            };
            if vis.dy() < b.height {
                let keep = vis.dy().max(0) as usize;
                view = view.split('\n').take(keep).collect::<Vec<_>>().join("\n");
            }
            if vis.dx() < b.width {
                let max_w = vis.dx().max(0) as usize;
                view = view
                    .split('\n')
                    .map(|line| ansi::truncate(line, max_w, ""))
                    .collect::<Vec<_>>()
                    .join("\n");
            }
            layers.push(lipgloss::new_layer(view).x(vis.min_x).y(vis.min_y));
        }
        layers
    }

    pub(crate) fn visible_items(&mut self) -> Vec<(NotifBounds, Rect)> {
        let bottom = match self.clip_overflow() {
            Some(clip) => clip,
            None => self.height,
        };
        let screen = Rect::new(0, 0, self.width.max(0), bottom.max(0));
        let bounds = self.item_bounds().to_vec();
        let mut out = Vec::new();
        for b in bounds {
            if b.row >= bottom {
                break;
            }
            let r = Rect::new(b.col, b.row, b.col + b.width, b.row + b.height);
            let vis = r.intersect(screen);
            if !vis.empty() {
                out.push((b, vis));
            }
        }
        out
    }

    pub fn open(&self) -> bool {
        !self.items.is_empty()
    }

    pub(crate) fn item_bounds(&mut self) -> &[NotifBounds] {
        if !self.open() || self.width <= 0 {
            return &[];
        }
        let cur_theme = styles::current_theme();
        let theme_matches = self
            .layout
            .theme
            .as_ref()
            .is_some_and(|t| Arc::ptr_eq(t, &cur_theme));
        if !theme_matches {
            self.layout_stack();
        }
        let lift = self.avoidance.lift.min(self.layout.top);
        if lift != self.layout.lift {
            let delta = self.layout.lift - lift;
            for b in &mut self.layout.bounds {
                b.row += delta;
            }
            self.layout.lift = lift;
        }
        &self.layout.bounds
    }

    fn layout_stack(&mut self) {
        let st = styles::current();
        let mw = self.max_width();
        let mut total_height: i32 = 0;
        let mut view_width: i32 = 0;
        let mut bounds = Vec::with_capacity(self.items.len());
        for item in self.items.iter().rev() {
            let view = item.render(&st, mw, false, false, false);
            let (w, h) = lipgloss::size(&view);
            let (w, h) = (w as i32, h as i32);
            bounds.push(NotifBounds {
                id: item.id,
                row: total_height,
                col: 0,
                width: w,
                height: h,
                text: item.text.clone(),
                kind: item.kind,
                view,
            });
            total_height += h;
            view_width = view_width.max(w);
        }

        let row = (self.height - total_height - NOTIFICATION_PADDING).max(0);
        let col = (self.width - view_width - NOTIFICATION_PADDING).max(0);
        for b in &mut bounds {
            b.row += row;
            b.col = col + view_width - b.width;
        }
        self.layout = StackLayout {
            theme: Some(st.theme.clone()),
            bounds,
            lift: 0,
            top: row,
            revision: self.layout.revision + 1,
        };
    }

    fn item_at(&mut self, x: i32, y: i32) -> Option<NotifBounds> {
        for (b, vis) in self.visible_items() {
            if vis.contains(x, y) {
                return Some(b);
            }
        }
        None
    }

    pub fn close_button_hit(&mut self, x: i32, y: i32) -> Option<u64> {
        let st = styles::current();
        let b = self.item_at(x, y)?;
        if b.hits_close(&st, x, y) {
            Some(b.id)
        } else {
            None
        }
    }

    pub fn body_hit(&mut self, x: i32, y: i32) -> Option<(u64, String)> {
        let st = styles::current();
        let b = self.item_at(x, y)?;
        if !b.hits_close(&st, x, y) {
            Some((b.id, b.text))
        } else {
            None
        }
    }

    pub fn copy_hit(&mut self, x: i32, y: i32) -> Option<(u64, String)> {
        let (id, text) = self.body_hit(x, y)?;
        if id != self.hovered_id || id == self.close_hovered_id {
            return None;
        }
        Some((id, text))
    }

    pub fn handle_click(&mut self, x: i32, y: i32) -> Cmd {
        match self.close_button_hit(x, y) {
            Some(id) => Cmd::msg(DismissMsg { id }),
            None => Cmd::none(),
        }
    }

    fn find_item_index(&self, id: u64) -> Option<usize> {
        self.items.iter().position(|item| item.id == id)
    }

    pub fn handle_mouse_motion(&mut self, x: i32, y: i32) -> Cmd {
        self.mouse_x = x;
        self.mouse_y = y;
        self.mouse_known = true;

        let st = styles::current();
        let item = self.item_at(x, y);
        let new_hovered_id = item.as_ref().map_or(0, |b| b.id);
        let new_close_hovered_id = match item {
            Some(b) if b.hits_close(&st, x, y) => b.id,
            _ => 0,
        };

        let mut cmd = Cmd::none();
        if new_hovered_id != self.hovered_id {
            self.copied_id = 0;

            if self.hovered_id != 0 {
                if let Some(idx) = self.find_item_index(self.hovered_id) {
                    let it = &self.items[idx];
                    cmd = make_timer_cmd(it.id, it.timer_gen, self.auto_hide_duration);
                }
            }

            if new_hovered_id != 0 {
                if let Some(idx) = self.find_item_index(new_hovered_id) {
                    self.items[idx].timer_gen += 1;
                }
            }

            self.hovered_id = new_hovered_id;
        }

        self.close_hovered_id = new_close_hovered_id;
        cmd
    }
}

pub(crate) fn close_button_position(st: &styles::Styles, b: &NotifBounds) -> (i32, i32) {
    let style = b.kind.style(st);
    let x = b.col + b.width - style.get_border_right_size() as i32 - 1 - CLOSE_INSET as i32;
    let y = b.row + style.get_border_top_size() as i32;
    (x, y)
}

impl NotifBounds {
    fn hits_close(&self, st: &styles::Styles, x: i32, y: i32) -> bool {
        let (cx, cy) = close_button_position(st, self);
        x == cx && y == cy
    }
}

fn overlay_close_button(
    rendered: &str,
    st: &styles::Styles,
    style: &Style,
    hovered: bool,
) -> String {
    let mut lines: Vec<String> = rendered.split('\n').map(String::from).collect();
    let line_idx = style.get_border_top_size();
    if line_idx >= lines.len() {
        return rendered.to_string();
    }

    let glyph = if hovered {
        st.no_style
            .clone()
            .foreground(st.error)
            .bold(true)
            .render(CLOSE_GLYPH)
    } else {
        st.no_style
            .clone()
            .foreground(st.text_secondary)
            .render(CLOSE_GLYPH)
    };

    let target_col = (lipgloss::width(&lines[line_idx]) as isize)
        - (style.get_border_right_size() as isize)
        - 1
        - (CLOSE_INSET as isize);
    let Some(idx) = visible_column_byte_index(&lines[line_idx], target_col) else {
        return rendered.to_string();
    };
    let ch_len = lines[line_idx][idx..]
        .chars()
        .next()
        .map_or(0, char::len_utf8);
    let mut replaced = String::with_capacity(lines[line_idx].len() + glyph.len());
    replaced.push_str(&lines[line_idx][..idx]);
    replaced.push_str(&glyph);
    replaced.push_str(&lines[line_idx][idx + ch_len..]);
    lines[line_idx] = replaced;
    lines.join("\n")
}

fn overlay_top_border_text(
    rendered: &str,
    st: &styles::Styles,
    style: &Style,
    label: &str,
) -> String {
    let mut lines: Vec<String> = rendered.split('\n').map(String::from).collect();
    if lines.is_empty() {
        return rendered.to_string();
    }

    let padded_label = format!(" {label} ");
    let label_width = lipgloss::width(&padded_label);
    let total_width = lipgloss::width(&lines[0]);

    if total_width < label_width + 4 {
        return rendered.to_string();
    }

    let bdr = st
        .no_style
        .clone()
        .foreground(style.get_border_top_foreground());
    let lbl = st.no_style.clone().foreground(st.text_muted_gray);
    lines[0] = format!(
        "{}{}{}{}",
        bdr.render("╭─"),
        lbl.render(&padded_label),
        bdr.render(&"─".repeat(total_width - 3 - label_width)),
        bdr.render("╮"),
    );

    lines.join("\n")
}

fn visible_column_byte_index(s: &str, target_col: isize) -> Option<usize> {
    if target_col < 0 {
        return None;
    }
    let target = target_col as usize;
    let bytes = s.as_bytes();
    let mut col = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\x1b' {
            let mut end = i + 1;
            while end < bytes.len() && bytes[end] != b'm' {
                end += 1;
            }
            if end < bytes.len() {
                end += 1;
            }
            i = end;
            continue;
        }
        if col == target {
            return Some(i);
        }
        let ch = s[i..].chars().next()?;
        i += ch.len_utf8();
        let w = ch.width().unwrap_or(1).max(1);
        col += w;
    }
    None
}
