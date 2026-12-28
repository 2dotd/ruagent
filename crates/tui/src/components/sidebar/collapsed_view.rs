//! Port of `docker-agent/pkg/tui/components/sidebar/collapsed_view.go`.

use crate::lipgloss;

/// Computed layout decisions for collapsed mode (`CollapsedViewModel`).
#[derive(Debug, Clone, Default)]
pub struct CollapsedViewModel {
    pub title_with_star: String,
    pub working_indicator: String,
    pub working_dir: String,
    pub usage_summary: String,
    pub info_line: String,
    pub plans_summary: String,

    pub title_and_indicator_on_one_line: bool,
    pub wd_and_usage_on_one_line: bool,
    pub content_width: usize,
}

impl CollapsedViewModel {
    pub fn line_count(&self) -> usize {
        let mut lines = 1; // divider
        lines += self.title_section_lines();

        if !self.working_dir.is_empty() && !self.usage_summary.is_empty() && self.wd_and_usage_on_one_line {
            lines += 1;
        } else {
            if !self.working_dir.is_empty() {
                lines += lines_needed(lipgloss::width(&self.working_dir), self.content_width);
            }
            if !self.usage_summary.is_empty() {
                lines += lines_needed(lipgloss::width(&self.usage_summary), self.content_width);
            }
        }

        if !self.info_line.is_empty() {
            lines += lipgloss::height(&self.info_line);
        }
        if !self.plans_summary.is_empty() {
            lines += lines_needed(lipgloss::width(&self.plans_summary), self.content_width);
        }
        lines
    }

    pub fn title_section_lines(&self) -> usize {
        if self.title_and_indicator_on_one_line {
            1
        } else if self.working_indicator.is_empty() {
            lines_needed(lipgloss::width(&self.title_with_star), self.content_width)
        } else {
            lines_needed(lipgloss::width(&self.title_with_star), self.content_width)
                + lines_needed(lipgloss::width(&self.working_indicator), self.content_width)
        }
    }
}

/// Renders the collapsed sidebar from a `CollapsedViewModel`.
pub fn render_collapsed_view(vm: &CollapsedViewModel) -> String {
    let mut lines = Vec::new();

    if vm.title_and_indicator_on_one_line {
        if vm.working_indicator.is_empty() {
            lines.push(vm.title_with_star.clone());
        } else {
            let gap = vm
                .content_width
                .saturating_sub(lipgloss::width(&vm.title_with_star) + lipgloss::width(&vm.working_indicator));
            lines.push(format!(
                "{}{}{}",
                vm.title_with_star,
                " ".repeat(gap),
                vm.working_indicator
            ));
        }
    } else if vm.working_indicator.is_empty() {
        lines.push(vm.title_with_star.clone());
    } else {
        lines.push(vm.title_with_star.clone());
        lines.push(vm.working_indicator.clone());
    }

    if !vm.working_dir.is_empty() && !vm.usage_summary.is_empty() && vm.wd_and_usage_on_one_line {
        let gap = vm
            .content_width
            .saturating_sub(lipgloss::width(&vm.working_dir) + lipgloss::width(&vm.usage_summary));
        lines.push(format!(
            "{}{}{}",
            vm.working_dir,
            " ".repeat(gap),
            vm.usage_summary
        ));
    } else {
        if !vm.working_dir.is_empty() {
            lines.push(vm.working_dir.clone());
        }
        if !vm.usage_summary.is_empty() {
            lines.push(vm.usage_summary.clone());
        }
    }

    if !vm.info_line.is_empty() {
        lines.push(vm.info_line.clone());
    }
    if !vm.plans_summary.is_empty() {
        lines.push(vm.plans_summary.clone());
    }

    lines.join("\n")
}

pub(crate) fn lines_needed(text_width: usize, content_width: usize) -> usize {
    if content_width == 0 || text_width == 0 {
        return 1;
    }
    text_width.div_ceil(content_width).max(1)
}
