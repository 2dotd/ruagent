//! Port of `docker-agent/pkg/tui/components/editor/banner.go` and `banner_hover.go`.

use std::sync::Arc;

use crate::animation::{HoverFade, TickMsg};
use crate::ansi;
use crate::lipgloss::new_style;
use crate::styles::{self, blend_color, APP_PADDING};
use crate::tea::Cmd;

use super::attachment_preview::AttachmentPreview;

const BANNER_CONTENT_OFFSET: usize = APP_PADDING;
const ATTACHMENT_BANNER_CHEVRON_EXPANDED: &str = "▾";
const ATTACHMENT_BANNER_CHEVRON_COLLAPSED: &str = "▸";
const ATTACHMENT_BANNER_MARGIN_TOP: usize = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BannerItem {
    pub label: String,
    pub placeholder: String,
}

#[derive(Debug, Clone)]
struct BannerRegion {
    start: usize,
    end: usize,
    y: usize,
    item: BannerItem,
}

pub(crate) type PreviewLoader = Arc<dyn Fn(&BannerItem) -> Option<AttachmentPreview> + Send + Sync>;

/// Renders the expandable bar above the editor that displays attachment pills (`attachmentBanner`).
pub(crate) struct AttachmentBanner {
    pub hover_fade: HoverFade<String>,
    pub attachments: Vec<BannerItem>,
    pub height: usize,
    pub max_height: usize,
    pub width: usize,
    regions: Vec<BannerRegion>,
    hidden: Vec<BannerItem>,
    can_expand: bool,
    expanded: bool,
    focused: bool,
    theme_gen: u64,
    view: String,
    pub load_preview: Option<PreviewLoader>,
}

impl AttachmentBanner {
    pub fn new() -> Self {
        Self {
            hover_fade: HoverFade::new(None, std::time::Duration::from_millis(180), None),
            attachments: Vec::new(),
            height: 0,
            max_height: 6,
            width: 0,
            regions: Vec::new(),
            hidden: Vec::new(),
            can_expand: false,
            expanded: false,
            focused: false,
            theme_gen: styles::theme_generation(),
            view: String::new(),
            load_preview: None,
        }
    }

    pub fn set_items(&mut self, items: Vec<BannerItem>) {
        if self.attachments == items {
            return;
        }
        self.clear_hover();
        self.attachments = items;
        self.regions.clear();
        if self.attachments.is_empty() {
            self.focused = false;
        }
        self.reflow();
    }

    pub fn height(&self) -> usize {
        self.height
    }

    #[allow(dead_code)]
    pub fn can_expand(&self) -> bool {
        self.can_expand
    }

    #[allow(dead_code)]
    pub fn set_bounds(&mut self, width: usize, max_height: usize) {
        self.set_max_height(max_height);
        self.set_size(width);
    }

    pub fn attachment_at_position(&self, x: usize, y: usize) -> Option<AttachmentPreview> {
        let item = self.hit_test_position(x, y)?;
        let loader = self.load_preview.as_ref()?;
        loader(item)
    }

    pub fn toggle(&mut self) {
        if !self.can_expand {
            return;
        }
        self.expanded = !self.expanded;
        self.regions.clear();
        self.reflow();
    }

    #[allow(dead_code)]
    pub fn set_focused(&mut self, focused: bool) {
        let focused = focused && !self.attachments.is_empty() && self.height > 0;
        if self.focused == focused {
            return;
        }
        self.focused = focused;
        self.reflow();
    }

    #[allow(dead_code)]
    pub fn set_max_height(&mut self, height: usize) {
        if self.max_height == height {
            return;
        }
        self.clear_hover();
        self.max_height = height;
        self.regions.clear();
        self.reflow();
    }

    pub fn summary_y(&self) -> usize {
        self.height.saturating_sub(1).min(2)
    }

    pub fn set_size(&mut self, total_width: usize) {
        let gen = styles::theme_generation();
        if self.width == total_width && self.theme_gen == gen {
            return;
        }
        self.clear_hover();
        self.width = total_width;
        self.reflow();
    }

    pub fn view(&self) -> &str {
        &self.view
    }

    pub fn hover(&mut self, x: usize, y: usize) -> Cmd {
        let mut targets = Vec::new();
        if self.toggle_at(x, y) {
            targets.push("count".to_string());
        }
        if let Some(item) = self.hit_test_position(x, y) {
            targets.push(item.placeholder.clone());
        }
        self.hover_fade.set(&targets)
    }

    pub fn tick(&mut self, tick: &TickMsg) {
        if self.hover_fade.tick() {
            self.reflow();
            tick.mark_dirty();
        }
    }

    pub fn clear_hover(&mut self) {
        if self.hover_fade.clear() {
            self.reflow();
        }
    }

    pub fn toggle_at(&self, x: usize, y: usize) -> bool {
        self.can_expand && x < self.width && y < self.height
    }

    fn render_pill(&self, item: &BannerItem) -> String {
        render_hovered_attachment_pill(item, self.hover_fade.fraction(&item.placeholder))
    }

    fn reflow(&mut self) {
        self.theme_gen = styles::theme_generation();
        self.regions.clear();
        self.hidden.clear();
        self.can_expand = false;
        self.height = 0;
        self.view.clear();
        if self.attachments.is_empty() || self.max_height == 0 {
            self.expanded = false;
            self.focused = false;
            return;
        }
        self.height = (2 + ATTACHMENT_BANNER_MARGIN_TOP).min(self.max_height);
        if self.width == 0 {
            self.expanded = false;
            return;
        }

        let left_padding = APP_PADDING.min(self.width);
        let right_padding = APP_PADDING.min(self.width - left_padding);
        let inner_width = self.width - left_padding - right_padding;
        let count = if self.attachments.len() == 1 {
            "1 attachment".to_string()
        } else {
            format!("{} attachments", self.attachments.len())
        };
        let (mut left, mut right) = self.prepare_summary(inner_width, &count);
        self.can_expand = !self.hidden.is_empty()
            && self.max_height > self.height
            && ansi::string_width(&right) > 0;
        if !self.can_expand {
            self.expanded = false;
        } else {
            let chevron = if self.expanded {
                ATTACHMENT_BANNER_CHEVRON_EXPANDED
            } else {
                ATTACHMENT_BANNER_CHEVRON_COLLAPSED
            };
            let (l, r) = self.prepare_summary(inner_width, &format!("{count} {chevron}"));
            left = l;
            right = r;
            let s = styles::current();
            if self.focused {
                right = s
                    .attachment_size_style
                    .clone()
                    .underline(true)
                    .render(&ansi::strip(&right));
            }
            let rw = ansi::string_width(&right);
            let count_width = rw.saturating_sub(2);
            right = format!(
                "{}{}",
                hover_attachment_text(
                    &ansi::cut(&right, 0, count_width),
                    self.hover_fade.fraction(&"count".to_string())
                ),
                ansi::cut(&right, count_width, rw)
            );
        }

        let s = styles::current();
        let mut rows = Vec::new();
        if self.height >= 3 {
            rows.push(" ".repeat(inner_width));
        }
        if self.height >= 2 {
            rows.push(
                s.resize_handle_style
                    .render(&"─".repeat(inner_width)),
            );
        }
        let gap = inner_width.saturating_sub(ansi::string_width(&left) + ansi::string_width(&right));
        rows.push(format!("{left}{}{right}", " ".repeat(gap)));
        if self.expanded {
            for item in &self.hidden {
                if rows.len() >= self.max_height {
                    break;
                }
                let pill = ansi::truncate(&self.render_pill(item), inner_width, "…");
                let pw = ansi::string_width(&pill);
                self.regions.push(BannerRegion {
                    start: 0,
                    end: pw,
                    y: rows.len(),
                    item: item.clone(),
                });
                rows.push(format!(
                    "{pill}{}",
                    " ".repeat(inner_width.saturating_sub(pw))
                ));
            }
        }
        self.height = rows.len();
        self.view = new_style()
            .padding(&[0, right_padding, 0, left_padding])
            .render(&rows.join("\n"));
    }

    fn prepare_summary(&mut self, inner_width: usize, count: &str) -> (String, String) {
        self.regions.clear();
        self.hidden.clear();
        let right_budget = inner_width.saturating_sub(4.min(inner_width) + 2);
        let mut right = ansi::truncate(count, right_budget, "");
        for chevron in [
            ATTACHMENT_BANNER_CHEVRON_COLLAPSED,
            ATTACHMENT_BANNER_CHEVRON_EXPANDED,
        ] {
            let suffix = format!(" {chevron}");
            if let Some(stem) = count.strip_suffix(&suffix) {
                if right_budget > 0 {
                    right = ansi::truncate(stem, right_budget.saturating_sub(2), "");
                    if !right.is_empty() {
                        right.push(' ');
                    }
                    right.push_str(chevron);
                }
            }
        }
        let s = styles::current();
        right = s.attachment_size_style.render(&right);
        let mut left_budget = if right.is_empty() {
            inner_width
        } else {
            inner_width.saturating_sub(ansi::string_width(&right) + 2)
        };
        let mut full_width = 0usize;
        for (i, item) in self.attachments.iter().enumerate() {
            full_width += ansi::string_width(&render_hovered_attachment_pill(item, 0.0));
            if i > 0 {
                full_width += 2;
            }
        }
        let overflow_cue =
            self.attachments.len() > 1 && full_width > left_budget && left_budget >= 3;
        if overflow_cue {
            left_budget = left_budget.saturating_sub(2);
        }
        let mut left = String::new();
        for (i, item) in self.attachments.iter().enumerate() {
            let mut pill = self.render_pill(item);
            let mut start = ansi::string_width(&left);
            if i > 0 {
                start += 2;
                if start + ansi::string_width(&pill) > left_budget {
                    self.hidden = self.attachments[i..].to_vec();
                    break;
                }
                left.push_str("  ");
            } else {
                pill = ansi::truncate(&pill, left_budget, "…");
            }
            let end = start + ansi::string_width(&pill);
            if end > start {
                self.regions.push(BannerRegion {
                    start,
                    end,
                    y: self.summary_y(),
                    item: item.clone(),
                });
            }
            left.push_str(&pill);
        }
        if !self.hidden.is_empty() && overflow_cue {
            left.push_str(" …");
        }
        (left, right)
    }

    pub(crate) fn hit_test_position(&self, x: usize, y: usize) -> Option<&BannerItem> {
        if self.regions.is_empty() || x >= self.width || y >= self.height {
            return None;
        }
        let rel = x.checked_sub(BANNER_CONTENT_OFFSET)?;
        for region in &self.regions {
            if y == region.y && rel >= region.start && rel < region.end {
                return Some(&region.item);
            }
        }
        None
    }
}

fn render_hovered_attachment_pill(item: &BannerItem, progress: f64) -> String {
    let stripped: String = ansi::strip(&item.label)
        .chars()
        .map(|r| if r.is_control() { ' ' } else { r })
        .collect();
    let (name, size) = parse_label(&stripped);
    let s = styles::current();
    let mut pill = format!(
        "{}{}",
        s.attachment_icon_style.render("📎 "),
        hover_attachment_text(&s.attachment_badge_style.render(name), progress)
    );
    if !size.is_empty() {
        pill.push(' ');
        pill.push_str(&s.attachment_size_style.render(size));
    }
    pill
}

fn parse_label(label: &str) -> (&str, &str) {
    if let Some(idx) = label.rfind(" (") {
        if label.ends_with(')') && idx > 0 {
            return (&label[..idx], &label[idx + 1..]);
        }
    }
    (label, "")
}

fn hover_attachment_text(text: &str, progress: f64) -> String {
    if progress == 0.0 {
        return text.to_string();
    }
    let s = styles::current();
    let fg = blend_color(s.info, s.text_primary, progress);
    s.base_style
        .clone()
        .foreground(fg)
        .bold(true)
        .render(&ansi::strip(text))
}
