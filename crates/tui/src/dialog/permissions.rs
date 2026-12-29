//! Port of `docker-agent/pkg/tui/dialog/permissions.go`.

use std::any::Any;

use ruagent_runtime::runtime::PermissionsInfo;

use crate::components::scrollview;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{render_separator, render_title};
use crate::dialog::common::dialog::Dialog;
use crate::dialog::readonly_scroll_dialog::{ReadOnlyScrollDialog, ReadOnlyScrollDialogSize};
use crate::styles;
use crate::tea::{Cmd, Msg};

/// Displays the configured tool permissions (`permissionsDialog`).
pub(crate) struct PermissionsDialog {
    scroll: ReadOnlyScrollDialog,
}

/// Creates a new dialog showing tool permission rules (`NewPermissionsDialog`).
pub fn new_permissions_dialog(
    perms: Option<PermissionsInfo>,
    yolo_enabled: bool,
) -> Box<dyn Dialog> {
    let size = ReadOnlyScrollDialogSize {
        width_percent: 60,
        min_width: 40,
        max_width: 120,
        height_percent: 70,
        height_max: 30,
    };
    let scroll = ReadOnlyScrollDialog::new(
        size,
        Box::new(move |content_width, _max_height| {
            render_lines(perms.as_ref(), yolo_enabled, content_width)
        }),
    );
    Box::new(PermissionsDialog { scroll })
}

fn render_lines(
    perms: Option<&PermissionsInfo>,
    yolo_enabled: bool,
    content_width: i32,
) -> Vec<String> {
    let st = styles::current();
    let mut lines = vec![
        render_title(
            "Tool Permissions",
            content_width,
            st.dialog_title_style.clone(),
        ),
        render_separator(content_width),
        String::new(),
        render_yolo_status(yolo_enabled),
        String::new(),
    ];

    match perms {
        None => {
            lines.push(st.muted_style.render("No permission patterns configured."));
            lines.push(String::new());
        }
        Some(p) => {
            if !p.deny.is_empty() {
                lines.push(render_section_header(
                    "Deny",
                    "Always blocked, even with yolo mode",
                ));
                lines.push(String::new());
                for pattern in &p.deny {
                    lines.push(render_pattern(pattern, true));
                }
                lines.push(String::new());
            }

            if !p.allow.is_empty() {
                lines.push(render_section_header(
                    "Allow",
                    "Auto-approved without confirmation",
                ));
                lines.push(String::new());
                for pattern in &p.allow {
                    lines.push(render_pattern(pattern, false));
                }
                lines.push(String::new());
            }

            if !p.ask.is_empty() {
                lines.push(render_section_header(
                    "Ask",
                    "Always requires confirmation, even for read-only tools",
                ));
                lines.push(String::new());
                for pattern in &p.ask {
                    lines.push(render_ask_pattern(pattern));
                }
                lines.push(String::new());
            }

            if p.allow.is_empty() && p.ask.is_empty() && p.deny.is_empty() {
                lines.push(st.muted_style.render("No permission patterns configured."));
                lines.push(String::new());
            }
        }
    }

    lines
}

fn render_yolo_status(yolo_enabled: bool) -> String {
    let st = styles::current();
    let label = st.base_style.clone().bold(true).render("Yolo Mode: ");
    let status = if yolo_enabled {
        format!(
            "{}{}",
            st.base_style.clone().foreground(st.success).render("ON"),
            st.muted_style.render(" (auto-approve unmatched tools)")
        )
    } else {
        format!(
            "{}{}",
            st.base_style
                .clone()
                .foreground(st.text_secondary)
                .render("OFF"),
            st.muted_style.render(" (ask for unmatched tools)")
        )
    };
    format!("{label}{status}")
}

fn render_section_header(title: &str, description: &str) -> String {
    let st = styles::current();
    let header = st
        .base_style
        .clone()
        .bold(true)
        .foreground(st.text_secondary)
        .render(title);
    let desc = st.muted_style.render(&format!(" - {description}"));
    format!("{header}{desc}")
}

fn render_pattern(pattern: &str, is_deny: bool) -> String {
    let st = styles::current();
    let (icon, style) = if is_deny {
        ("✗", st.base_style.clone().foreground(st.error))
    } else {
        ("✓", st.base_style.clone().foreground(st.success))
    };
    format!(
        "{}  {}",
        style.render(icon),
        st.base_style
            .clone()
            .foreground(st.highlight)
            .render(pattern)
    )
}

fn render_ask_pattern(pattern: &str) -> String {
    let st = styles::current();
    let style = st.base_style.clone().foreground(st.text_secondary);
    format!(
        "{}  {}",
        style.render("?"),
        st.base_style
            .clone()
            .foreground(st.highlight)
            .render(pattern)
    )
}

impl Sizeable for PermissionsDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.scroll.set_size(width, height)
    }
}

impl Model for PermissionsDialog {
    fn init(&mut self) -> Cmd {
        self.scroll.init()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        self.scroll.update(msg)
    }

    fn view(&mut self) -> String {
        self.scroll.view()
    }
}

impl Dialog for PermissionsDialog {
    fn position(&mut self) -> (i32, i32) {
        self.scroll.position()
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.scroll.scrollview)
    }
}
