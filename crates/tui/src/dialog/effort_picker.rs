//! Port of `docker-agent/pkg/tui/dialog/effort_picker.go`.

use ruagent_support::effort::Level;

use crate::bubbles::key::{self, Binding};
use crate::components::toolcommon::effort_gauge;
use crate::core::layout::{Model, Sizeable};
use crate::lipgloss::{self, Position};
use crate::messages::SetThinkingLevelMsg;
use crate::styles;
use crate::tea::{self, Cmd, KeyPressMsg, Msg, WindowSizeMsg};

use super::base::{close_dialog_cmd, handle_quit, BaseDialog, Content};
use super::common::base::style_with_width;
use super::common::dialog::Dialog;

const EFFORT_PICKER_WIDTH_PERCENT: i32 = 40;
// Wide enough that the three help-key bindings fit on a single line.
const EFFORT_PICKER_MIN_WIDTH: i32 = 46;
const EFFORT_PICKER_MAX_WIDTH: i32 = 50;

#[derive(Debug, Clone)]
struct EffortPickerKeys {
    close: Binding,
    up: Binding,
    down: Binding,
    home: Binding,
    end: Binding,
    enter: Binding,
}

fn effort_picker_keys() -> EffortPickerKeys {
    EffortPickerKeys {
        close: Binding::new().with_keys(&["esc", "q"]),
        up: Binding::new().with_keys(&["up", "k", "ctrl+k"]),
        down: Binding::new().with_keys(&["down", "j", "ctrl+j"]),
        home: Binding::new().with_keys(&["home", "g"]),
        end: Binding::new().with_keys(&["end", "G"]),
        enter: Binding::new().with_keys(&["enter"]),
    }
}

/// Lets the user pick a reasoning-effort level for the current model among
/// the levels that model supports. It backs `/effort` when no level argument
/// is given.
pub(crate) struct EffortPickerDialog {
    base: BaseDialog,
    levels: Vec<Level>,
    current: Option<Level>,
    selected: i32,
}

/// `NewEffortPickerDialog` creates an effort picker over the given supported
/// levels. Deviation: Go passes an empty `effort.Level` when the active
/// configuration doesn't map onto a listed level; Rust models that with
/// `None`.
pub fn new_effort_picker_dialog(levels: Vec<Level>, current: Option<Level>) -> Box<dyn Dialog> {
    Box::new(new_effort_picker_dialog_inner(levels, current))
}

pub(crate) fn new_effort_picker_dialog_inner(
    levels: Vec<Level>,
    current: Option<Level>,
) -> EffortPickerDialog {
    let mut selected = 0;
    if let Some(current) = current {
        for (i, level) in levels.iter().enumerate() {
            if *level == current {
                selected = i as i32;
                break;
            }
        }
    }
    EffortPickerDialog {
        base: BaseDialog::new(),
        levels,
        current,
        selected,
    }
}

impl EffortPickerDialog {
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
        let keys = effort_picker_keys();
        if key::matches(msg, &[&keys.close]) {
            return close_dialog_cmd();
        }
        if key::matches(msg, &[&keys.up]) {
            if self.selected > 0 {
                self.selected -= 1;
            }
        } else if key::matches(msg, &[&keys.down]) {
            if self.selected < self.levels.len() as i32 - 1 {
                self.selected += 1;
            }
        } else if key::matches(msg, &[&keys.home]) {
            self.selected = 0;
        } else if key::matches(msg, &[&keys.end]) {
            self.selected = (self.levels.len() as i32 - 1).max(0);
        } else if key::matches(msg, &[&keys.enter]) {
            return self.handle_selection();
        }
        Cmd::none()
    }

    fn handle_selection(&self) -> Cmd {
        if self.selected < 0 || self.selected as usize >= self.levels.len() {
            return Cmd::none();
        }
        let level = self.levels[self.selected as usize];
        tea::sequence(vec![
            close_dialog_cmd(),
            Cmd::msg(SetThinkingLevelMsg {
                level: level.to_string(),
            }),
        ])
    }

    fn view_dialog(&self) -> String {
        let st = styles::current();
        let width = self.base.compute_dialog_width(
            EFFORT_PICKER_WIDTH_PERCENT,
            EFFORT_PICKER_MIN_WIDTH,
            EFFORT_PICKER_MAX_WIDTH,
        );
        let inner = self.base.content_width(width, 2);

        let rows: Vec<String> = self
            .levels
            .iter()
            .enumerate()
            .map(|(i, level)| self.render_level(*level, i as i32 == self.selected))
            .collect();
        let row_refs: Vec<&str> = rows.iter().map(String::as_str).collect();
        let joined = lipgloss::join_vertical(Position::Left, &row_refs);

        let mut content = Content::new(inner);
        content
            .add_title("Select Reasoning Effort")
            .add_separator()
            .add_space()
            .add_content(&joined)
            .add_space()
            .add_help_keys(&[
                "↑/↓".to_string(),
                "navigate".to_string(),
                "enter".to_string(),
                "select".to_string(),
                "esc".to_string(),
                "cancel".to_string(),
            ]);
        let rendered = content.build();

        style_with_width(st.dialog_style.clone(), width).render(&rendered)
    }

    /// Draws one list entry: the six-cell effort gauge (empty for none,
    /// matching the sidebar's visual language), the level name, and a
    /// "(current)" badge on the active level.
    fn render_level(&self, level: Level, selected: bool) -> String {
        let st = styles::current();
        let (name_style, badge_style) = if selected {
            (
                st.palette_selected_action_style.clone(),
                st.badge_current_style.clone().background(st.moby_blue),
            )
        } else {
            (
                st.palette_unselected_action_style.clone(),
                st.badge_current_style.clone(),
            )
        };

        let mut name = name_style.render(&format!(" {level} "));
        if self.current == Some(level) {
            name.push_str(&badge_style.render("(current)"));
        }
        format!("{} {}", effort_gauge(level), name)
    }
}

impl Sizeable for EffortPickerDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for EffortPickerDialog {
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

impl Dialog for EffortPickerDialog {
    fn position(&mut self) -> (i32, i32) {
        let view = self.view_dialog();
        self.base.center_dialog(&view)
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
#[path = "effort_picker_test.rs"]
mod effort_picker_test;
