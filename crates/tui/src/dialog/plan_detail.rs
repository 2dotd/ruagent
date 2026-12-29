//! Port of `docker-agent/pkg/tui/dialog/plan_detail.go`.

use std::any::Any;
use std::time::SystemTime;

use ruagent_runtime::plans::{Plan, Ref};

use crate::bubbles::key::{self, Binding};
use crate::components::markdown;
use crate::components::scrollview;
use crate::components::toolcommon::{truncate_text, wrap_lines_words};
use crate::core::cmd_handler;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{
    center_position, close_dialog_cmd, handle_quit, render_help_keys, render_separator,
    render_title, BaseDialog,
};
use crate::dialog::common::dialog::{Dialog, OpenDialogMsg};
use crate::dialog::plan_browser::{
    new_plan_delete_confirm_dialog, new_plan_status_dialog, plan_cell, plan_label,
    plan_mutation_guard, plan_ref, plan_time_ago, plan_version_label, plan_version_or_zero,
    PlanDetailDataMsg,
};
use crate::lipgloss::{self, Position};
use crate::messages::{EditPlanMsg, ExportPlanMsg, RefreshPlansMsg};
use crate::styles;
use crate::tea::{Cmd, KeyPressMsg, Msg, WindowSizeMsg};

#[derive(Debug, Clone)]
struct PlanDetailKeyMap {
    escape: Binding,
    refresh: Binding,
    export: Binding,
    status: Binding,
    delete: Binding,
    edit: Binding,
}

fn default_plan_detail_key_map() -> PlanDetailKeyMap {
    PlanDetailKeyMap {
        escape: Binding::new().with_keys(&["esc", "q"]),
        refresh: Binding::new().with_keys(&["r"]),
        export: Binding::new().with_keys(&["x"]),
        status: Binding::new().with_keys(&["s"]),
        delete: Binding::new().with_keys(&["d"]),
        edit: Binding::new().with_keys(&["e"]),
    }
}

const PLAN_DETAIL_CHROME: i32 = 4;

/// Shows one plan in full (`planDetailDialog`).
pub(crate) struct PlanDetailDialog {
    base: BaseDialog,
    plan: Plan,
    pub(crate) scrollview: scrollview::Model,
    key_map: PlanDetailKeyMap,
    pub(crate) now: Box<dyn Fn() -> SystemTime + Send>,
    content_lines: Option<Vec<String>>,
    rendered_for: i32,
}

/// Creates the detail dialog for one plan (`NewPlanDetailDialog`).
pub fn new_plan_detail_dialog(plan: Plan) -> Box<dyn Dialog> {
    Box::new(PlanDetailDialog {
        base: BaseDialog::new(),
        plan,
        scrollview: scrollview::Model::new()
            .with_key_map(Some(scrollview::read_only_scroll_key_map()))
            .with_reserve_scrollbar_space(true),
        key_map: default_plan_detail_key_map(),
        now: Box::new(SystemTime::now),
        content_lines: None,
        rendered_for: 0,
    })
}

impl PlanDetailDialog {
    pub(crate) fn plan_ref_val(&self) -> Ref {
        plan_ref(&self.plan)
    }

    fn handle_key_press(&mut self, msg: &KeyPressMsg) -> Cmd {
        let quit = handle_quit(msg);
        if !quit.is_none() {
            return quit;
        }
        if key::matches(msg, &[&self.key_map.escape]) {
            return close_dialog_cmd();
        }
        if key::matches(msg, &[&self.key_map.refresh]) {
            return cmd_handler(RefreshPlansMsg);
        }
        if key::matches(msg, &[&self.key_map.export]) {
            return cmd_handler(ExportPlanMsg {
                plan_ref: self.plan_ref_val(),
            });
        }
        if key::matches(msg, &[&self.key_map.status]) {
            if let Some(cmd) = plan_mutation_guard(&self.plan, "status") {
                return cmd;
            }
            return cmd_handler(OpenDialogMsg {
                model: new_plan_status_dialog(
                    &self.plan.name,
                    &self.plan.status,
                    self.plan.version.unwrap_or(0),
                ),
                originating_event: None,
            });
        }
        if key::matches(msg, &[&self.key_map.delete]) {
            if let Some(cmd) = plan_mutation_guard(&self.plan, "delete") {
                return cmd;
            }
            return cmd_handler(OpenDialogMsg {
                model: new_plan_delete_confirm_dialog(
                    &self.plan.name,
                    self.plan.version.unwrap_or(0),
                ),
                originating_event: None,
            });
        }
        if key::matches(msg, &[&self.key_map.edit]) {
            if let Some(cmd) = plan_mutation_guard(&self.plan, "edit") {
                return cmd;
            }
            return cmd_handler(EditPlanMsg {
                plan_ref: self.plan_ref_val(),
                expected_version: plan_version_or_zero(&self.plan),
            });
        }
        Cmd::none()
    }

    fn dialog_size(&self) -> (i32, i32, i32) {
        let dialog_width = self.base.compute_dialog_width(80, 60, 110);
        let max_height = (self.base.height() * 80 / 100).min(40);
        let content_width =
            self.base.content_width(dialog_width, 2) - self.scrollview.reserved_cols() as i32;
        (dialog_width, max_height, content_width)
    }

    fn header_lines(&self, content_width: i32) -> Vec<String> {
        let st = styles::current();
        let p = &self.plan;
        let title = format!("Plan: {}", p.name);

        let mut lines = vec![
            render_title(
                &truncate_text(&title, content_width as isize),
                content_width,
                st.dialog_title_style.clone(),
            ),
            render_separator(content_width),
        ];

        let field = |label: &str, value: &str| -> String {
            let l = st.muted_style.render(&plan_cell(label, 9));
            let v = st
                .dialog_content_style
                .render(&truncate_text(value, (content_width - 10).max(1) as isize));
            format!("{l}{v}")
        };

        lines.push(field("Scope", "shared — collaborative, versioned"));
        lines.push(field("Name", &p.name));
        if !p.title.is_empty() {
            lines.push(field("Title", &p.title));
        }
        lines.push(field("Status", plan_label(&p.status)));
        lines.push(field("Version", &plan_version_label(p.version)));
        lines.push(field("Author", plan_label(&p.author)));
        lines.push(field("Updated", &self.updated_label()));
        lines.push(render_separator(content_width));
        lines
    }

    fn updated_label(&self) -> String {
        let Some(dt) = self.plan.updated_at else {
            return "-".to_string();
        };
        let ts = dt.timestamp();
        let date_str = dt.format("%Y-%m-%d %H:%M").to_string();
        let ago = plan_time_ago((self.now)(), ts, &dt.format("%b %-d").to_string());
        format!("{date_str} ({ago})")
    }

    fn render_content(&mut self, content_width: i32) -> Vec<String> {
        if let Some(ref lines) = self.content_lines {
            if self.rendered_for == content_width {
                return lines.clone();
            }
        }

        let content = self.plan.content.trim_end_matches('\n');
        let st = styles::current();
        let mut lines = if content.trim().is_empty() {
            vec![st.muted_style.clone().italic(true).render("(empty plan)")]
        } else {
            let rendered = markdown::new_renderer_without_copy_icon(content_width.max(1) as usize)
                .render(content);
            if rendered.is_empty() {
                wrap_lines_words(content, content_width as isize)
            } else {
                rendered
                    .trim_end_matches('\n')
                    .split('\n')
                    .map(String::from)
                    .collect()
            }
        };

        let cap_style = crate::lipgloss::Style::default().max_width(content_width.max(0) as usize);
        for l in &mut lines {
            if lipgloss::width(l) as i32 > content_width {
                *l = cap_style.render(l);
            }
        }

        self.content_lines = Some(lines.clone());
        self.rendered_for = content_width;
        lines
    }

    fn help_keys(&self) -> Vec<String> {
        [
            "↑/↓", "scroll", "r", "refresh", "x", "export", "s", "status", "e", "edit", "d",
            "delete", "esc", "close",
        ]
        .into_iter()
        .map(String::from)
        .collect()
    }

    fn viewport(&self, header_count: usize) -> usize {
        let (_, max_height, _) = self.dialog_size();
        (max_height - header_count as i32 - 2 - PLAN_DETAIL_CHROME).max(1) as usize
    }
}

impl Sizeable for PlanDetailDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        let cmd = self.base.set_size(width as i32, height as i32);
        let (_, _, content_width) = self.dialog_size();
        let region_width = (content_width + self.scrollview.reserved_cols() as i32).max(0) as usize;
        let header_len = self.header_lines(content_width).len();
        let vp = self.viewport(header_len);
        self.scrollview.set_size(region_width, vp);
        cmd
    }
}

impl Model for PlanDetailDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        let (handled, cmd) = self.scrollview.update(&msg);
        if handled {
            return cmd;
        }
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        if let Some(data) = msg.downcast_ref::<PlanDetailDataMsg>() {
            if plan_ref(&data.plan) == self.plan_ref_val() {
                self.plan = data.plan.clone();
                self.content_lines = None;
                self.rendered_for = 0;
            }
            return Cmd::none();
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            return self.handle_key_press(k);
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let (dialog_width, _, content_width) = self.dialog_size();
        let region_width = content_width + self.scrollview.reserved_cols() as i32;

        let header = self.header_lines(content_width);
        let content_lines = self.render_content(content_width);
        let viewport = self.viewport(header.len());

        self.scrollview
            .set_size(region_width.max(0) as usize, viewport);
        let (dialog_row, dialog_col) = self.position();
        self.scrollview.set_position(
            dialog_col + 3,
            dialog_row + PLAN_DETAIL_CHROME / 2 + header.len() as i32,
        );
        let len = content_lines.len();
        self.scrollview.set_content(content_lines, len);

        let scroll_out = self.scrollview.view();
        let mut scroll_lines: Vec<String> = scroll_out.split('\n').map(String::from).collect();
        while scroll_lines.len() < viewport {
            scroll_lines.push(String::new());
        }
        scroll_lines.truncate(viewport);

        let help = self.help_keys();
        let mut parts: Vec<String> = Vec::with_capacity(header.len() + viewport + 2);
        parts.extend(header);
        parts.extend(scroll_lines);
        parts.push(String::new());
        parts.push(render_help_keys(region_width, &help));
        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        let content = lipgloss::join_vertical(Position::Left, &refs);

        styles::current()
            .dialog_style
            .clone()
            .padding(&[1, 2])
            .width(dialog_width.max(0) as usize)
            .render(&content)
    }
}

impl Dialog for PlanDetailDialog {
    fn position(&mut self) -> (i32, i32) {
        let (dialog_width, max_height, _) = self.dialog_size();
        center_position(
            self.base.width(),
            self.base.height(),
            dialog_width,
            max_height,
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.scrollview)
    }

    fn plan_ref(&self) -> Option<&str> {
        Some(&self.plan.name)
    }
}

#[cfg(test)]
#[path = "plan_detail_test.rs"]
mod plan_detail_test;
