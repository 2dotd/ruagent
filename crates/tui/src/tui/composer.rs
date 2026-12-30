//! Port of `docker-agent/pkg/tui/composer_height.go`, `composer_layout.go`,
//! and `composer_context.go`.

use std::time::Duration;

use crate::animation::{ease_out_cubic, Transition, MEDIUM_DURATION, SHORT_DURATION};
use crate::ansi;
use crate::components::contextbar;
use crate::styles;
use crate::tea::Cmd;

#[allow(dead_code)]
pub(crate) const COMPOSER_MIN_ROWS: usize = 1;
#[allow(dead_code)]
pub(crate) const EDITOR_SHRINK_DELAY: Duration = MEDIUM_DURATION;
#[allow(dead_code)]
pub(crate) const EDITOR_SHRINK_DURATION: Duration = SHORT_DURATION;

#[allow(dead_code)]
pub(crate) struct ComposerHeight {
    pub(crate) rows: usize,
    pub(crate) target: usize,
    pub(crate) from: usize,
    pub(crate) manual_rows: usize,
    pub(crate) extra_rows: usize,
    pub(crate) chrome_rows: usize,
    pub(crate) column_width: usize,
    pub(crate) banner_rows: usize,
    pub(crate) separator_rows: usize,
    pub(crate) tab_rows: usize,
    pub(crate) strip_rows: usize,
    pub(crate) footer_rows: usize,
    pub(crate) indicator_rows: usize,
    pub(crate) history_value: String,
    pub(crate) focus_motion: bool,
    pub(crate) motion: Transition,
}

impl ComposerHeight {
    pub(crate) fn new(ar: &std::sync::Arc<crate::animation::Runtime>) -> Self {
        Self {
            rows: 0,
            target: 0,
            from: 0,
            manual_rows: 0,
            extra_rows: 0,
            chrome_rows: 0,
            column_width: 0,
            banner_rows: 0,
            separator_rows: 0,
            tab_rows: 0,
            strip_rows: 0,
            footer_rows: 0,
            indicator_rows: 0,
            history_value: String::new(),
            focus_motion: false,
            motion: Transition::new(ar.clone()),
        }
    }
}

/// Geometry shared by painting, completion, and pointer routing (`composerDock`).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ComposerDock {
    pub(crate) width: usize,
    pub(crate) banner_top: usize,
    pub(crate) separator_top: usize,
    pub(crate) tabs_top: usize,
    pub(crate) editor_top: usize,
    pub(crate) strip_top: usize,
    pub(crate) footer_top: usize,
}

impl ComposerDock {
    #[allow(dead_code)]
    pub(crate) fn contains_x(self, x: i32) -> bool {
        x >= 0 && (x as usize) < self.width
    }

    pub(crate) fn tab_origin(self) -> usize {
        styles::EDITOR_H_MARGIN.min(self.width / 2)
    }

    #[allow(dead_code)]
    pub(crate) fn contains_tab_x(self, x: i32) -> bool {
        let orig = self.tab_origin() as i32;
        x >= orig && x < orig + self.tab_width() as i32
    }

    pub(crate) fn tab_width(self) -> usize {
        self.width.saturating_sub(2 * self.tab_origin())
    }

    pub(crate) fn strip_origin(self) -> usize {
        let st = styles::current();
        if self.width <= st.editor_style.get_horizontal_frame_size() + 2 {
            return 0;
        }
        self.tab_origin()
    }

    pub(crate) fn strip_width(self) -> usize {
        self.width.saturating_sub(2 * self.strip_origin())
    }
}

pub(crate) fn composer_rows(view: &str, x: usize, width: usize, height: usize) -> String {
    let mut rows = Vec::with_capacity(height);
    for row in view.split('\n') {
        if rows.len() == height {
            break;
        }
        rows.push(format!(
            "{}{}",
            " ".repeat(x),
            ansi::truncate(row, width, "")
        ));
    }
    while rows.len() < height {
        rows.push(String::new());
    }
    rows.join("\n")
}

#[allow(dead_code)]
pub(crate) fn delayed_editor_shrink(t: f64) -> f64 {
    let total = (EDITOR_SHRINK_DELAY + EDITOR_SHRINK_DURATION).as_secs_f64();
    let delay = EDITOR_SHRINK_DELAY.as_secs_f64();
    if total <= delay || t <= delay / total {
        return 0.0;
    }
    let local = (t * total - delay) / (total - delay);
    ease_out_cubic(local.clamp(0.0, 1.0))
}

#[allow(dead_code)]
pub(crate) fn settle_height_cmd(
    c: &mut ComposerHeight,
    target: usize,
    ceiling: usize,
    focus_changed: bool,
    current_editor_value: &str,
    focused_content: bool,
    pane_hidden: bool,
) -> Cmd {
    if c.rows > ceiling {
        c.motion.cancel();
        c.rows = ceiling;
    }
    if !c.history_value.is_empty() && c.history_value != current_editor_value {
        c.history_value.clear();
    }
    if !focus_changed && c.focus_motion && c.motion.running() && c.target == target {
        return Cmd::none();
    }
    if c.rows == 0
        || target == c.rows
        || pane_hidden
        || (!focus_changed
            && (c.manual_rows != 0 || (target > c.rows && c.history_value.is_empty())))
    {
        c.motion.cancel();
        c.rows = target;
        c.target = target;
        c.history_value.clear();
        return Cmd::none();
    }
    let (duration, ease): (Duration, fn(f64) -> f64) =
        if target < c.rows && !focused_content && !focus_changed {
            (
                EDITOR_SHRINK_DELAY + EDITOR_SHRINK_DURATION,
                delayed_editor_shrink,
            )
        } else {
            (EDITOR_SHRINK_DURATION, ease_out_cubic)
        };
    if c.motion.running() && c.target == target && c.motion.duration() == duration {
        return Cmd::none();
    }
    c.from = c.rows;
    c.target = target;
    c.focus_motion = focus_changed;
    c.motion.start(duration, Some(ease))
}

pub(crate) fn context_bar_height() -> usize {
    contextbar::HEIGHT
}

use crate::components::completion::Manager as _;
use crate::components::editor::content_height::ContentLineCounter as _;
use crate::components::editor::Editor as _;
use crate::service::PauseState;
use crate::tea;

use super::model::{AppModel, FocusedPanel};

impl AppModel {
    /// Go `composerChromeRows`.
    pub(crate) fn composer_chrome_rows(&mut self) -> usize {
        let st = styles::current();
        let mut remaining = self
            .height
            .saturating_sub(st.editor_style.get_vertical_frame_size() + 2);
        let lean_indicator = self.active_tab().is_some_and(|t| {
            t.chat_page.is_working() || t.session_state.pause_state() != PauseState::None
        });
        let (status_h, tab_h) = (self.status_bar.height(), self.tab_bar.height());
        let c = &mut self.composer;
        c.separator_rows = 0;
        c.tab_rows = 0;
        c.strip_rows = 0;
        c.footer_rows = 0;
        c.indicator_rows = 0;
        if !self.lean_mode {
            c.separator_rows = 1.min(remaining);
            remaining -= c.separator_rows;
            c.footer_rows = status_h.min(remaining);
            remaining -= c.footer_rows;
            c.tab_rows = tab_h.min(remaining);
            remaining -= c.tab_rows;
            c.strip_rows = context_bar_height().min(remaining);
        } else if lean_indicator {
            c.indicator_rows = 1.min(remaining);
        }
        let total = c.separator_rows + c.tab_rows + c.strip_rows + c.footer_rows + c.indicator_rows;
        if self.composer.tab_rows == 0 {
            self.tab_bar.cancel_hover();
        }
        total
    }

    /// Go `prepareComposerBanner`.
    pub(crate) fn prepare_composer_banner(&mut self, chrome: usize) -> Cmd {
        let st = styles::current();
        let extra = self.composer_extra_rows();
        let limit = (self.height as isize)
            - chrome as isize
            - st.editor_style.get_vertical_frame_size() as isize
            - extra as isize
            - 2;
        let width = self.width;
        let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
            return Cmd::none();
        };
        tab.editor
            .banner_mut()
            .set_bounds(width, 6.min(limit.max(0) as usize));
        let collapse = self.focused_panel == FocusedPanel::Attachments
            && (tab.editor.banner_height() == 0 || !tab.editor.banner_mut().can_expand());
        if collapse {
            return self.set_panel_focus(FocusedPanel::Editor);
        }
        Cmd::none()
    }

    /// Go `composerExtraRows`.
    pub(crate) fn composer_extra_rows(&self) -> usize {
        usize::from(
            self.active_tab()
                .is_some_and(|t| t.editor.is_history_search_active()),
        )
    }

    /// Go `composerRowLimits`.
    pub(crate) fn composer_row_limits(&self, chrome: usize, extra: usize) -> (usize, usize) {
        let st = styles::current();
        let banner = self.active_tab().map_or(0, |t| t.editor.banner_height());
        let available = ((self.height as isize)
            - chrome as isize
            - extra as isize
            - banner as isize
            - st.editor_style.get_vertical_frame_size() as isize
            - 1)
        .max(1) as usize;
        let half = ((self.height as isize - 6) / 2 - 1).max(COMPOSER_MIN_ROWS as isize) as usize;
        let ceiling = available.min(half);
        (COMPOSER_MIN_ROWS.min(ceiling), ceiling)
    }

    /// Go `composerTextTarget`.
    pub(crate) fn composer_text_target(
        &mut self,
        width: usize,
        floor: usize,
        ceiling: usize,
    ) -> usize {
        if self.focused_panel == FocusedPanel::Content {
            return floor;
        }
        let mut rows = self.composer.manual_rows;
        if rows == 0 {
            if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
                rows = tab.editor.content_line_count(width);
            }
        }
        rows.max(floor).min(ceiling)
    }

    /// Go `settleComposerHeight`.
    pub(crate) fn settle_composer_height(
        &mut self,
        target: usize,
        ceiling: usize,
        focus_changed: bool,
    ) -> Cmd {
        let value = self
            .active_tab()
            .map(|t| t.editor.value())
            .unwrap_or_default();
        let focused_content = self.focused_panel == FocusedPanel::Content;
        if !self.composer.motion.running() {
            self.composer
                .motion
                .set_runtime(std::sync::Arc::clone(&self.ar));
        }
        settle_height_cmd(
            &mut self.composer,
            target,
            ceiling,
            focus_changed,
            &value,
            focused_content,
            self.pane_hidden,
        )
    }

    /// Go `syncComposerHeight`.
    pub(crate) fn sync_composer_height(&mut self) -> Cmd {
        self.sync_composer_height_for_focus(false)
    }

    /// Go `syncComposerHeightForFocus`.
    pub(crate) fn sync_composer_height_for_focus(&mut self, focus_changed: bool) -> Cmd {
        if !self.ready || self.height == 0 {
            return Cmd::none();
        }
        let chrome = self.composer_chrome_rows();
        let extra = self.composer_extra_rows();
        let banner_cmd = self.prepare_composer_banner(chrome);
        let (floor, ceiling) = self.composer_row_limits(chrome, extra);
        let value = self
            .active_tab()
            .map(|t| t.editor.value())
            .unwrap_or_default();
        let history_interrupted =
            !self.composer.history_value.is_empty() && self.composer.history_value != value;
        let width = self.composer_editor_width();
        let banner = self.active_tab().map_or(0, |t| t.editor.banner_height());
        let target = self.composer_text_target(width, floor, ceiling);
        let c = &self.composer;
        if banner == c.banner_rows
            && width == c.column_width
            && !focus_changed
            && !history_interrupted
            && target == c.target
            && chrome == c.chrome_rows
            && extra == c.extra_rows
            && c.rows <= ceiling
        {
            return banner_cmd;
        }
        tea::batch(vec![
            banner_cmd,
            self.resize_composer(chrome, extra, target, ceiling, focus_changed),
        ])
    }

    /// Go `resizeComposer`.
    pub(crate) fn resize_composer(
        &mut self,
        chrome: usize,
        extra: usize,
        target: usize,
        ceiling: usize,
        focus_changed: bool,
    ) -> Cmd {
        self.composer.chrome_rows = chrome;
        self.composer.extra_rows = extra;
        self.composer.banner_rows = self.active_tab().map_or(0, |t| t.editor.banner_height());
        self.composer.column_width = self.composer_editor_width();
        let cmd = self.settle_composer_height(target, ceiling, focus_changed);
        tea::batch(vec![cmd, self.layout_composer()])
    }

    /// Go `tickComposerHeight`.
    pub(crate) fn tick_composer_height(&mut self, tick: &crate::animation::TickMsg) -> Cmd {
        let c = &mut self.composer;
        if !c.motion.running() {
            return Cmd::none();
        }
        c.motion.tick();
        if !c.motion.running() {
            c.history_value.clear();
            c.focus_motion = false;
        }
        let rows = c.motion.lerp(c.from as i64, c.target as i64).max(0) as usize;
        if rows == c.rows {
            return Cmd::none();
        }
        c.rows = rows;
        tick.mark_dirty();
        self.layout_composer()
    }

    /// Go `layoutComposer`.
    pub(crate) fn layout_composer(&mut self) -> Cmd {
        let editor_width = self.composer_editor_width();
        let rows = self.composer.rows + self.composer.extra_rows;
        let (width, height) = (self.width, self.height);
        let chrome = self.composer.chrome_rows;
        let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
            return Cmd::none();
        };
        tab.editor.set_size(editor_width, rows);
        let (_, editor_height) = tab.editor.get_size();
        let banner = tab.editor.banner_height();
        self.composer.banner_rows = banner;
        self.content_height = height.saturating_sub(chrome + editor_height + banner);
        let content_height = self.content_height;
        let chat_cmd = self
            .tabs
            .get_mut(&self.active_tab_id)
            .map_or_else(Cmd::none, |t| t.chat_page.set_size(width, content_height));
        let d = self.composer_dock();
        self.tab_bar.set_width(d.tab_width());
        self.context_bar.set_width(d.strip_width());
        self.completions
            .set_anchor(d.tab_origin(), d.width, height.saturating_sub(d.banner_top));
        if !self.lean_mode {
            self.tour.set_size(width, height, content_height);
        }
        chat_cmd
    }

    /// Go `composerEditorWidth`.
    pub(crate) fn composer_editor_width(&self) -> usize {
        self.width
            .saturating_sub(styles::current().editor_style.get_horizontal_frame_size())
    }

    /// Go `resetComposerHeight`.
    pub(crate) fn reset_composer_height(&mut self) {
        self.composer.motion.cancel();
        self.composer = ComposerHeight::new(&self.ar);
    }

    /// Go `composerDock`.
    pub(crate) fn composer_dock(&self) -> ComposerDock {
        let mut d = ComposerDock {
            width: self.width,
            banner_top: self.content_height,
            ..Default::default()
        };
        let (banner, height) = self.active_tab().map_or((0, 0), |t| {
            (t.editor.banner_height(), t.editor.get_size().1)
        });
        d.separator_top = d.banner_top + banner;
        d.tabs_top = d.separator_top + self.composer.separator_rows;
        d.editor_top = d.tabs_top + self.composer.tab_rows + self.composer.indicator_rows;
        d.strip_top = d.editor_top + height;
        d.footer_top = d.strip_top + self.composer.strip_rows;
        d
    }

    /// Go `editorMouse`.
    pub(crate) fn editor_mouse(&self, x: i32, y: i32) -> (i32, i32) {
        let d = self.composer_dock();
        let frame = styles::current().editor_style.clone();
        let mut x = x;
        if d.width > frame.get_horizontal_frame_size() + 2 {
            x -= (frame.get_margin_left() + frame.get_padding_left()) as i32;
        }
        (x, y - d.editor_top as i32 - frame.get_padding_top() as i32)
    }

    /// Go `composerView`.
    pub(crate) fn composer_view(&mut self) -> String {
        let d = self.composer_dock();
        let mut rows = Vec::new();
        let mut add = |view: &str, x: usize, width: usize, height: usize| {
            if height > 0 {
                rows.push(composer_rows(view, x, width, height));
            }
        };
        let banner_view = self
            .active_tab_mut()
            .map(|t| t.editor.banner_mut().view().to_string())
            .unwrap_or_default();
        add(&banner_view, 0, d.width, d.separator_top - d.banner_top);
        if self.composer.separator_rows > 0 {
            add(
                &self.render_resize_handle(d.width),
                0,
                d.width,
                self.composer.separator_rows,
            );
        }
        if self.composer.tab_rows > 0 {
            let tv = self.tab_bar.view();
            add(&tv, d.tab_origin(), d.tab_width(), self.composer.tab_rows);
        }
        if self.composer.indicator_rows > 0 {
            let iv = self.render_lean_working_indicator();
            add(&iv, 0, d.width, self.composer.indicator_rows);
        }
        let ev = self
            .active_tab()
            .map(|t| t.editor.view())
            .unwrap_or_default();
        add(&ev, 0, d.width, d.strip_top - d.editor_top);
        if self.composer.strip_rows > 0 {
            let cv = self.context_bar.view();
            add(
                &cv,
                d.strip_origin(),
                d.strip_width(),
                self.composer.strip_rows,
            );
        }
        rows.join("\n")
    }

    /// Go `setPanelFocus`.
    pub(crate) fn set_panel_focus(&mut self, panel: FocusedPanel) -> Cmd {
        if self.focused_panel == panel {
            return Cmd::none();
        }
        let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
            return Cmd::none();
        };
        tab.editor
            .banner_mut()
            .set_focused(panel == FocusedPanel::Attachments);
        self.focused_panel = panel;
        self.status_bar.invalidate_cache();
        if panel == FocusedPanel::Content {
            tab.editor.blur();
            return tab.chat_page.focus_messages();
        }
        tab.chat_page.blur_messages();
        if panel == FocusedPanel::Attachments {
            tab.editor.blur();
            return Cmd::none();
        }
        tab.editor.focus()
    }

    /// Go `syncComposerContext`.
    pub(crate) fn sync_composer_context(&mut self) -> Cmd {
        if self.lean_mode {
            self.context_bar.set_context_usage_direct(0, 0);
            return Cmd::none();
        }
        if self
            .startup_context_page
            .as_ref()
            .is_some_and(|id| *id != self.active_tab_id)
        {
            self.startup_context_page = None;
        }
        let (used, limit, known) = self
            .active_tab()
            .map(|t| t.chat_page.active_context_usage())
            .unwrap_or((0, 0, false));
        if !known && self.active_conversation_started() {
            // Keep the last visible fill until the conversation reports usage.
            self.context_bar.hold();
            return Cmd::none();
        }
        let direct = self.startup_context_page.is_some()
            || self.pane_hidden
            || self.composer.strip_rows == 0;
        if !known || limit <= 0 {
            if !direct {
                return self.context_bar.set_context_usage(0, 0);
            }
            self.context_bar.set_context_usage_direct(0, 0);
            return Cmd::none();
        }
        if direct {
            self.startup_context_page = None;
            self.context_bar.set_context_usage_direct(used, limit);
            return Cmd::none();
        }
        self.context_bar.set_context_usage(used, limit)
    }

    /// Go `activeConversationStarted`.
    pub(crate) fn active_conversation_started(&self) -> bool {
        let Some(sess) = self.application.session() else {
            return false;
        };
        let sess = sess.read().unwrap();
        let (input, output) = sess.usage();
        input != 0 || output != 0 || sess.message_count() > 0
    }
}
