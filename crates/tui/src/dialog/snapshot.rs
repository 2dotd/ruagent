//! Port of `docker-agent/pkg/tui/dialog/snapshot.go`.

use crate::bubbles::key::{self, Binding};
use crate::components::toolcommon::pluralize;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::common::base::style_with_width;
use crate::lipgloss::{self, Position};
use crate::messages::ResetSnapshotMsg;
use crate::styles;
use crate::tea::{self, Cmd, KeyPressMsg, Msg, WindowSizeMsg};

use super::base::{close_dialog_cmd, handle_quit, BaseDialog, Content};
use super::common::dialog::{CloseDialogMsg, Dialog};

const SNAPSHOTS_DIALOG_WIDTH_PERCENT: i32 = 60;
const SNAPSHOTS_DIALOG_MIN_WIDTH: i32 = 40;
const SNAPSHOTS_DIALOG_MAX_WIDTH: i32 = 70;

#[derive(Debug, Clone)]
struct SnapshotKeys {
    close: Binding,
    up: Binding,
    down: Binding,
    home: Binding,
    end: Binding,
}

fn snapshot_keys() -> SnapshotKeys {
    SnapshotKeys {
        close: Binding::new().with_keys(&["esc", "q"]),
        up: Binding::new().with_keys(&["up", "k"]),
        down: Binding::new().with_keys(&["down", "j"]),
        home: Binding::new().with_keys(&["home", "g"]),
        end: Binding::new().with_keys(&["end", "G"]),
    }
}

/// Lists every captured snapshot and lets the user reset the workspace to
/// one of them (or to the original pre-agent state).
pub(crate) struct SnapshotsDialog {
    base: BaseDialog,
    // Number of files captured in each snapshot, oldest first. An empty slice
    // puts the dialog in its empty state.
    file_counts: Vec<i32>,
    // The highlighted entry. 0 = `<original>`, N = snapshot N.
    selected: i32,
}

/// `NewSnapshotsDialog` creates a snapshots dialog. `file_counts` must be in
/// chronological order (oldest first).
pub fn new_snapshots_dialog(file_counts: Vec<i32>) -> Box<dyn Dialog> {
    Box::new(SnapshotsDialog {
        base: BaseDialog::new(),
        file_counts,
        selected: 0,
    })
}

impl SnapshotsDialog {
    fn update_dialog(&mut self, msg: Msg) -> Cmd {
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.base.set_size(ws.width as i32, ws.height as i32);
        }
        if let Some(key) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(key);
            if !quit.is_none() {
                return quit;
            }
            return self.handle_key(key);
        }
        Cmd::none()
    }

    fn handle_key(&mut self, msg: &KeyPressMsg) -> Cmd {
        let keys = snapshot_keys();
        if key::matches(msg, &[&keys.close]) {
            return close_dialog_cmd();
        }
        if key::matches(msg, &[&keys.up]) {
            if self.selected > 0 {
                self.selected -= 1;
            }
        } else if key::matches(msg, &[&keys.down]) {
            if self.selected < self.file_counts.len() as i32 {
                self.selected += 1;
            }
        } else if key::matches(msg, &[&keys.home]) {
            self.selected = 0;
        } else if key::matches(msg, &[&keys.end]) {
            self.selected = self.file_counts.len() as i32;
        } else if msg.to_string() == "r" {
            if self.file_counts.is_empty() {
                return Cmd::none();
            }
            return tea::sequence(vec![
                Cmd::msg(CloseDialogMsg::default()),
                Cmd::msg(ResetSnapshotMsg {
                    keep: self.selected.max(0) as usize,
                }),
            ]);
        }
        Cmd::none()
    }

    fn view_dialog(&self) -> String {
        let st = styles::current();
        let width = self.base.compute_dialog_width(
            SNAPSHOTS_DIALOG_WIDTH_PERCENT,
            SNAPSHOTS_DIALOG_MIN_WIDTH,
            SNAPSHOTS_DIALOG_MAX_WIDTH,
        );
        let inner = self.base.content_width(width, 2);

        let mut content = Content::new(inner);
        content.add_title("Snapshots").add_separator().add_space();

        if !self.file_counts.is_empty() {
            let count = format!(
                "{} captured",
                pluralize(self.file_counts.len() as i64, "snapshot", "snapshots")
            );
            content
                .add_content(
                    &style_with_width(st.dialog_options_style.clone(), inner).render(&count),
                )
                .add_space();
        }

        content
            .add_content(&self.body_content(&st, inner))
            .add_space()
            .add_help_keys(&self.help_keys());
        let body = content.build();

        style_with_width(st.dialog_style.clone(), width).render(&body)
    }

    /// Returns either the empty-state line or the snapshot list, depending on
    /// whether any snapshots were captured.
    fn body_content(&self, st: &styles::Styles, inner: i32) -> String {
        if self.file_counts.is_empty() {
            let mut style = st
                .dialog_content_style
                .clone()
                .italic(true)
                .foreground(st.text_muted);
            if inner > 0 {
                style = style.width(inner as usize);
            }
            return style
                .align(&[Position::Center])
                .render("No snapshots taken yet.");
        }

        let mut rows = Vec::with_capacity(self.file_counts.len() + 1);
        rows.push(self.render_row(
            st,
            "<original>",
            "restore the initial state",
            self.selected == 0,
            inner,
        ));
        for (i, count) in self.file_counts.iter().enumerate() {
            rows.push(self.render_row(
                st,
                &format!("Snapshot {}", i + 1),
                &pluralize(*count as i64, "file", "files"),
                self.selected == i as i32 + 1,
                inner,
            ));
        }
        let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
        lipgloss::join_vertical(Position::Left, &refs)
    }

    fn help_keys(&self) -> Vec<String> {
        if self.file_counts.is_empty() {
            vec!["esc".to_string(), "close".to_string()]
        } else {
            vec![
                "↑/↓".to_string(),
                "navigate".to_string(),
                "r".to_string(),
                "restore".to_string(),
                "esc".to_string(),
                "close".to_string(),
            ]
        }
    }

    /// Draws a single list entry with the name on the left and a short
    /// description right-aligned within `width`.
    fn render_row(
        &self,
        st: &styles::Styles,
        name: &str,
        desc: &str,
        selected: bool,
        width: i32,
    ) -> String {
        let (name_style, desc_style) = if selected {
            (
                st.palette_selected_action_style.clone(),
                st.palette_selected_desc_style.clone(),
            )
        } else {
            (
                st.palette_unselected_action_style.clone(),
                st.palette_unselected_desc_style.clone(),
            )
        };
        let left = name_style.render(&format!(" {name} "));
        let right = desc_style.render(&format!(" {desc} "));
        let gap = (width - lipgloss::width(&left) as i32).max(0) as usize;
        format!(
            "{left}{}",
            lipgloss::place_horizontal(gap, Position::Right, &right, " ", Some(&desc_style))
        )
    }
}

impl Sizeable for SnapshotsDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for SnapshotsDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        self.update_dialog(msg)
    }

    fn view(&mut self) -> String {
        self.view_dialog()
    }
}

impl Dialog for SnapshotsDialog {
    fn position(&mut self) -> (i32, i32) {
        let view = self.view_dialog();
        self.base.center_dialog(&view)
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
