//! Port of `pkg/leantui/ui/screen.go`: aggregates the lean TUI
//! presentation models and lays out a full frame.

use std::sync::Arc;
use std::time::Duration;

use ruagent_tui::service::SessionStateReader;

use crate::shims::history::History;

use super::autocomplete::Autocomplete;
use super::editor::Editor;
use super::elicitation::ElicitationModel;
use super::settings::SettingsModel;
use super::status::{render_status, StatusModel};
use super::style::{st_muted, st_warning};
use super::text::{display_width, truncate};
use super::tool::{render_tool, ToolView};
use super::transcript::{spinner_line, PendingUserMessage, Transcript};

/// `Screen`: aggregates the lean TUI presentation models and lays out a full frame.
pub struct Screen {
    pub transcript: Transcript,
    pub editor: Editor,
    pub autocomplete: Autocomplete,
    pub status: StatusModel,
    pub confirm: Option<ConfirmModel>,
    pub elicitation: Option<ElicitationModel>,
    pub settings: Option<SettingsModel>,
}

impl Screen {
    pub fn new(
        working_dir: &str,
        branch: &str,
        editor_placeholder: &str,
        history_store: Option<History>,
    ) -> Self {
        let editor = match history_store {
            Some(h) => Editor::new_with_history(editor_placeholder, h),
            None => Editor::new(editor_placeholder),
        };
        Self {
            transcript: Transcript::new(),
            editor,
            autocomplete: Autocomplete::new(),
            status: StatusModel {
                working_dir: working_dir.to_string(),
                branch: branch.to_string(),
                ..Default::default()
            },
            confirm: None,
            elicitation: None,
            settings: None,
        }
    }

    /// `Frame`: produces `(lines, cursor_line, cursor_col)`.
    pub fn frame(
        &mut self,
        width: usize,
        _height: usize,
        elapsed: Duration,
        busy: bool,
        session_state: Option<Arc<dyn SessionStateReader>>,
        pending_users: &[PendingUserMessage],
    ) -> (Vec<String>, usize, usize) {
        let mut lines =
            self.transcript
                .lines(width, elapsed, busy, session_state, pending_users);

        lines.extend(self.autocomplete.render(width));
        lines.push(render_input_separator(width, elapsed, busy));

        let input_start = lines.len();
        let (cursor_line, cursor_col) = if let Some(confirm) = self.confirm.as_mut() {
            let confirm_lines = confirm.render(width);
            let cl = input_start + confirm_lines.len().saturating_sub(1);
            let cc = confirm_lines
                .last()
                .map(|l| display_width(l).min(width.saturating_sub(1)))
                .unwrap_or(0);
            lines.extend(confirm_lines);
            (cl, cc)
        } else if let Some(elicitation) = self.elicitation.as_ref() {
            let (el_lines, row, col) = elicitation.render(width);
            lines.extend(el_lines);
            (input_start + row, col)
        } else if let Some(settings) = self.settings.as_ref() {
            let settings_lines = settings.render(width);
            let cl = input_start + settings_lines.len().saturating_sub(1);
            lines.extend(settings_lines);
            (cl, 0)
        } else {
            let (editor_lines, row, col) = self.editor.layout(width);
            lines.extend(editor_lines);
            (input_start + row, col)
        };

        lines.push(String::new());
        lines.extend(render_status(&self.status, width));

        (lines, cursor_line, cursor_col)
    }
}

fn render_input_separator(width: usize, elapsed: Duration, busy: bool) -> String {
    if !busy {
        return st_muted().render(&"─".repeat(width));
    }
    let label = format!("{} {} ", st_muted().render("── "), spinner_line(elapsed));
    let rem = width.saturating_sub(display_width(&label));
    truncate(
        &format!("{label}{}", st_muted().render(&"─".repeat(rem))),
        width,
    )
}

/// `ConfirmModel`: holds a pending tool-approval prompt.
pub struct ConfirmModel {
    pub tool: String,
    pub view: ToolView,
}

impl ConfirmModel {
    pub fn render(&mut self, width: usize) -> Vec<String> {
        let mut lines = vec![truncate(&st_warning().render("● Approve tool call"), width)];
        lines.extend(render_tool(&mut self.view, width));
        lines.push(truncate(
            &st_muted().render(
                "[y] yes   [a] always this tool   [b] auto-approve safe   [s] whole session   [n] no",
            ),
            width,
        ));
        lines
    }
}
