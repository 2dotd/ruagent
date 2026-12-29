//! Port of `docker-agent/pkg/tui/dialog/readonly_scroll_dialog.go`.

use crate::bubbles::key::{self, Binding};
use crate::components::scrollview;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::common::base::style_with_width;
use crate::dialog::common::dialog::Dialog;
use crate::lipgloss::{self, Position};
use crate::styles;
use crate::tea::{Cmd, KeyPressMsg, Msg, WindowSizeMsg};

use super::base::{center_position, close_dialog_cmd, render_help_keys, BaseDialog};

// Dialog chrome: border (top+bottom=2) + padding (top+bottom=2).
const DIALOG_CHROME: i32 = 4;

// The footer contains a blank line and the help keys.
const FOOTER_LINES: i32 = 2;

/// Sizing parameters for a read-only scroll dialog.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReadOnlyScrollDialogSize {
    pub(crate) width_percent: i32,
    pub(crate) min_width: i32,
    pub(crate) max_width: i32,
    pub(crate) height_percent: i32,
    pub(crate) height_max: i32,
}

/// Renders dialog content lines given the available width and max height.
pub(crate) type ContentRenderer = Box<dyn FnMut(i32, i32) -> Vec<String> + Send>;

/// Base for simple read-only dialogs with scrollable content. It handles
/// sizing, updates (scrollview + close key), positioning, and scrolling;
/// concrete dialogs provide a content renderer and help key bindings.
pub(crate) struct ReadOnlyScrollDialog {
    pub(crate) base: BaseDialog,
    pub(crate) scrollview: scrollview::Model,
    pub(crate) close_key: Binding,
    pub(crate) size: ReadOnlyScrollDialogSize,
    pub(crate) header_lines: i32,
    render: ContentRenderer,
    /// Pairs of `[key, description]` for the footer.
    pub(crate) help_keys: Vec<String>,
}

impl ReadOnlyScrollDialog {
    pub(crate) fn new(size: ReadOnlyScrollDialogSize, render: ContentRenderer) -> Self {
        Self {
            base: BaseDialog::new(),
            scrollview: scrollview::Model::new()
                .with_key_map(Some(scrollview::read_only_scroll_key_map()))
                .with_reserve_scrollbar_space(true),
            close_key: Binding::new()
                .with_keys(&["esc", "enter", "q"])
                .with_help("Esc", "close"),
            size,
            header_lines: 3,
            render,
            help_keys: vec![
                "↑↓".to_string(),
                "scroll".to_string(),
                "Esc".to_string(),
                "close".to_string(),
            ],
        }
    }

    pub(crate) fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    pub(crate) fn update(&mut self, msg: Msg) -> Cmd {
        let (handled, cmd) = self.scrollview.update(&msg);
        if handled {
            return cmd;
        }

        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.base.set_size(ws.width as i32, ws.height as i32);
        }
        if let Some(key) = msg.downcast_ref::<KeyPressMsg>() {
            if key::matches(key, &[&self.close_key]) {
                return close_dialog_cmd();
            }
        }
        Cmd::none()
    }

    pub(crate) fn dialog_width(&self) -> (i32, i32) {
        let s = self.size;
        let dialog_width =
            self.base
                .compute_dialog_width(s.width_percent, s.min_width, s.max_width);
        let content_width =
            self.base.content_width(dialog_width, 2) - self.scrollview.reserved_cols() as i32;
        (dialog_width, content_width)
    }

    /// Maximum number of scrollable lines that fit.
    pub(crate) fn max_viewport(&self) -> i32 {
        let s = self.size;
        let max_height = (self.base.height() * s.height_percent / 100).min(s.height_max);
        (max_height - self.header_lines - FOOTER_LINES - DIALOG_CHROME).max(1)
    }

    /// Actual dialog height based on content and viewport.
    pub(crate) fn dialog_height(&self, content_line_count: i32) -> i32 {
        let s = self.size;
        let max_height = (self.base.height() * s.height_percent / 100).min(s.height_max);
        let needed = content_line_count + self.header_lines + FOOTER_LINES + DIALOG_CHROME;
        needed.min(max_height)
    }

    pub(crate) fn position(&self) -> (i32, i32) {
        let (dialog_width, _) = self.dialog_width();
        // Use max possible height for stable centering.
        let s = self.size;
        let max_height = (self.base.height() * s.height_percent / 100).min(s.height_max);
        center_position(
            self.base.width(),
            self.base.height(),
            dialog_width,
            max_height,
        )
    }

    pub(crate) fn view(&mut self) -> String {
        let (dialog_width, content_width) = self.dialog_width();
        let max_viewport = self.max_viewport();
        let all_lines = (self.render)(content_width, max_viewport);

        let header_end = self.header_lines.max(0) as usize;
        let content_lines = all_lines[header_end..].to_vec();

        // Viewport: show all content if it fits, otherwise cap at maxViewport.
        let viewport = content_lines.len().min(max_viewport.max(0) as usize);

        let region_width = content_width + self.scrollview.reserved_cols() as i32;
        self.scrollview
            .set_size(region_width.max(0) as usize, viewport);

        let (dialog_row, dialog_col) = self.position();
        self.scrollview
            .set_position(dialog_col + 3, dialog_row + 2 + self.header_lines);
        self.scrollview
            .set_content(content_lines.clone(), content_lines.len());

        let scroll_out = self.scrollview.view();
        let mut scroll_out_lines: Vec<String> =
            scroll_out.split('\n').map(str::to_string).collect();
        while scroll_out_lines.len() < viewport {
            scroll_out_lines.push(String::new());
        }
        scroll_out_lines.truncate(viewport);

        let mut parts: Vec<String> = Vec::with_capacity(header_end + viewport + 2);
        parts.extend(all_lines[..header_end].iter().cloned());
        parts.extend(scroll_out_lines);
        parts.push(String::new());
        parts.push(render_help_keys(region_width, &self.help_keys));

        let height = self.dialog_height(content_lines.len() as i32);
        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        let content = lipgloss::join_vertical(Position::Left, &refs);
        let st = styles::current();
        let mut style = style_with_width(st.dialog_style.clone(), dialog_width).padding(&[1, 2]);
        if height > 0 {
            style = style.height(height as usize).max_height(height as usize);
        }
        style.render(&content)
    }
}

impl Sizeable for ReadOnlyScrollDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for ReadOnlyScrollDialog {
    fn init(&mut self) -> Cmd {
        ReadOnlyScrollDialog::init(self)
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        ReadOnlyScrollDialog::update(self, msg)
    }

    fn view(&mut self) -> String {
        ReadOnlyScrollDialog::view(self)
    }
}

impl Dialog for ReadOnlyScrollDialog {
    fn position(&mut self) -> (i32, i32) {
        ReadOnlyScrollDialog::position(self)
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.scrollview)
    }
}
