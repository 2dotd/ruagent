//! Port of `docker-agent/pkg/tui/components/statusbar/statusbar.go`:
//! single-line bottom status bar with key hints, persistent status notice,
//! title, and clickable "+ new tab" button.

#[cfg(test)]
mod tests;

use std::sync::Arc;

use crate::ansi;
use crate::core::KeyMapHelp;
use crate::lipgloss;
use crate::styles;

/// Displays key-binding help on the left and version/title info on the right.
/// When the tab bar is hidden (single tab), it also shows a clickable `+ new tab` button.
pub struct StatusBar {
    width: usize,
    help: Option<Arc<dyn KeyMapHelp + Send + Sync>>,
    title: String,
    status: String,

    show_new_tab: bool,
    new_tab_start_x: usize,
    new_tab_end_x: usize,

    cached: String,
    cache_dirty: bool,
}

impl StatusBar {
    pub fn new(help: Option<Arc<dyn KeyMapHelp + Send + Sync>>) -> Self {
        Self {
            width: 0,
            help,
            title: "docker agent".to_string(),
            status: String::new(),
            show_new_tab: false,
            new_tab_start_x: 0,
            new_tab_end_x: 0,
            cached: String::new(),
            cache_dirty: true,
        }
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    pub fn set_width(&mut self, width: usize) {
        if self.width != width {
            self.width = width;
            self.cache_dirty = true;
        }
    }

    pub fn set_help(&mut self, help: Option<Arc<dyn KeyMapHelp + Send + Sync>>) {
        self.help = help;
        self.cache_dirty = true;
    }

    pub fn set_status(&mut self, status: impl Into<String>) {
        let status = status.into();
        if self.status != status {
            self.status = status;
            self.cache_dirty = true;
        }
    }

    pub fn set_show_new_tab(&mut self, show: bool) {
        if self.show_new_tab != show {
            self.show_new_tab = show;
            self.cache_dirty = true;
        }
    }

    pub fn clicked_new_tab(&mut self, x: isize) -> bool {
        if !self.show_new_tab || x < 0 {
            return false;
        }
        if self.cache_dirty {
            self.rebuild();
        }
        let ux = x as usize;
        ux >= self.new_tab_start_x && ux < self.new_tab_end_x
    }

    pub fn height(&self) -> usize {
        1
    }

    pub fn invalidate_cache(&mut self) {
        self.cache_dirty = true;
    }

    fn rebuild(&mut self) {
        self.cache_dirty = false;
        self.new_tab_start_x = 0;
        self.new_tab_end_x = 0;

        if self.width == 0 {
            self.cached.clear();
            return;
        }

        let st = styles::current();
        let pad = 1.min((self.width - 1) / 2);
        let available = self.width - 2 * pad;
        let mut right = st.muted_style.render(&self.title);
        let status_w = lipgloss::width(&self.status);

        let mut new_tab_offset = 0usize;
        let mut new_tab_w = 0usize;

        if self.show_new_tab {
            let plus = st.highlight_white_style.render("+");
            let button = format!("{plus}{}", st.secondary_style.render(" new tab"));
            let separator = st.muted_style.render(" │ ");
            new_tab_w = lipgloss::width(&button);
            let full = format!("{separator}{button}  {right}");
            let mut budget = available;
            if status_w > 0 {
                budget = budget.saturating_sub(status_w + 1);
            }
            if lipgloss::width(&full) <= budget {
                right = full;
                new_tab_offset = lipgloss::width(&separator);
            } else if new_tab_w <= budget {
                right = button;
            } else if budget > 0 {
                right = plus;
                new_tab_w = 1;
            } else {
                right = String::new();
                new_tab_w = 0;
            }
        } else {
            right = ansi::truncate(&right, available, "");
        }

        let right_w = lipgloss::width(&right);
        let mut max_left_w = (available as isize) - (right_w as isize) - 1;
        if status_w > 0 && (status_w as isize) > max_left_w {
            let padding = " ".repeat(pad);
            self.cached = format!(
                "{padding}{}{padding}",
                ansi::truncate(&self.status, available, "")
            );
            return;
        }

        let mut left = String::new();
        if status_w > 0 {
            left = self.status.clone();
            max_left_w -= (status_w + 2) as isize;
        }
        if let Some(help_provider) = &self.help {
            if max_left_w > 0 {
                let help = help_provider.help();
                let mut parts = Vec::new();
                for b in help.short_help() {
                    let h = b.help();
                    if !h.key.is_empty() && !h.desc.is_empty() {
                        parts.push(format!(
                            "{} {}",
                            st.highlight_white_style.render(&h.key),
                            st.secondary_style.render(&h.desc)
                        ));
                    }
                }
                if !parts.is_empty() {
                    let hints = ansi::truncate(&parts.join("  "), max_left_w as usize, "...");
                    if !left.is_empty() && !hints.is_empty() {
                        left.push_str("  ");
                    }
                    left.push_str(&hints);
                }
            }
        }
        if !left.is_empty() {
            left = format!(" {left}");
        }
        let left_w = lipgloss::width(&left);

        let gap = self.width.saturating_sub(left_w + right_w + pad);
        if new_tab_w > 0 {
            self.new_tab_start_x = left_w + gap + new_tab_offset;
            self.new_tab_end_x = self.new_tab_start_x + new_tab_w;
        }

        self.cached = format!("{left}{}{right}{}", " ".repeat(gap), " ".repeat(pad));
    }

    pub fn view(&mut self) -> String {
        if self.cache_dirty {
            self.rebuild();
        }
        self.cached.clone()
    }
}
