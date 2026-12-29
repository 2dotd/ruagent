//! Port of `docker-agent/pkg/tui/dialog/theme_picker.go`.

use std::any::Any;

use crate::bubbles::key;
use crate::components::scrollview;
use crate::components::toolcommon::truncate_text;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{close_dialog_cmd, handle_quit, new_content, render_group_separator};
use crate::dialog::common::dialog::Dialog;
use crate::dialog::picker::{
    compare_picker_sort_keys, GroupedList, PickerCore, PickerLayout, PickerSortKeys,
    PICKER_HEIGHT_PERCENT, PICKER_LIST_START_OFFSET, PICKER_LIST_VERTICAL_OVERHEAD,
    PICKER_MAX_HEIGHT, PICKER_MAX_WIDTH, PICKER_MIN_WIDTH, PICKER_WIDTH_PERCENT,
};
use crate::lipgloss;
use crate::messages::{ChangeThemeMsg, ThemeCancelPreviewMsg, ThemeChangedMsg, ThemePreviewMsg};
use crate::styles::{self, USER_THEME_PREFIX};
use crate::tea::{self, Cmd, KeyPressMsg, MouseClickMsg, Msg, PasteMsg, WindowSizeMsg};

const CUSTOM_THEMES_SEPARATOR_LABEL: &str = "Custom themes";

const THEME_PICKER_LAYOUT: PickerLayout = PickerLayout {
    width_percent: PICKER_WIDTH_PERCENT,
    min_width: PICKER_MIN_WIDTH,
    max_width: PICKER_MAX_WIDTH,
    height_percent: PICKER_HEIGHT_PERCENT,
    max_height: PICKER_MAX_HEIGHT,
    list_overhead: PICKER_LIST_VERTICAL_OVERHEAD,
    list_start_offset: PICKER_LIST_START_OFFSET,
};

/// Selectable theme option (`ThemeChoice`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThemeChoice {
    pub r#ref: String,
    pub name: String,
    pub is_current: bool,
    pub is_default: bool,
    pub is_builtin: bool,
}

pub(crate) struct ThemePickerDialog {
    pub(crate) core: PickerCore,
    themes: Vec<ThemeChoice>,
    filtered: Vec<ThemeChoice>,
    original_theme_ref: String,
    last_preview_ref: String,
}

/// Creates a new theme picker dialog (`NewThemePickerDialog`).
pub fn new_theme_picker_dialog(
    themes: Vec<ThemeChoice>,
    original_theme_ref: &str,
) -> Box<dyn Dialog> {
    let mut d = ThemePickerDialog {
        core: PickerCore::new(THEME_PICKER_LAYOUT, "Type to search themes…"),
        themes: Vec::new(),
        filtered: Vec::new(),
        original_theme_ref: original_theme_ref.to_string(),
        last_preview_ref: String::new(),
    };
    d.core.text_input.char_limit = 100;

    let mut sorted = themes;
    sorted.sort_by(|a, b| compare_picker_sort_keys(&theme_sort_keys(a), &theme_sort_keys(b)));
    d.themes = sorted;
    d.filter_themes();

    for (i, t) in d.filtered.iter().enumerate() {
        if t.is_current {
            d.core.selected = i;
            let line = d.find_selected_line();
            d.core.scrollview.ensure_line_visible(line);
            break;
        }
    }
    if let Some(sel) = d.filtered.get(d.core.selected) {
        d.last_preview_ref = sel.r#ref.clone();
    }

    Box::new(d)
}

fn theme_sort_keys(t: &ThemeChoice) -> PickerSortKeys<'_> {
    PickerSortKeys {
        section: if t.is_builtin { 0 } else { 1 },
        is_current: t.is_current,
        is_default: t.is_default,
        name: &t.name,
        tiebreak: &t.r#ref,
    }
}

impl ThemePickerDialog {
    fn navigate_and_preview(&mut self, delta: isize) -> Cmd {
        let gl = self.build_list(0);
        let len = self.filtered.len();
        if self
            .core
            .navigate(delta, len, Some(&|idx| gl.line_for_item(idx)))
        {
            return self.emit_preview();
        }
        Cmd::none()
    }

    fn handle_input_change(&mut self, msg: &Msg) -> Cmd {
        let cmd = self.core.update_input(msg);
        if self.filter_themes() {
            let line = self.find_selected_line();
            self.core.scrollview.ensure_line_visible(line);
            return tea::batch(vec![cmd, self.emit_preview()]);
        }
        cmd
    }

    fn handle_selection(&self) -> Cmd {
        let Some(sel) = self.filtered.get(self.core.selected) else {
            return Cmd::none();
        };
        tea::sequence(vec![
            close_dialog_cmd(),
            Cmd::msg(ChangeThemeMsg {
                theme_ref: sel.r#ref.clone(),
            }),
        ])
    }

    fn emit_preview(&mut self) -> Cmd {
        let Some(selected) = self.filtered.get(self.core.selected) else {
            return Cmd::none();
        };
        if selected.r#ref == self.last_preview_ref {
            return Cmd::none();
        }
        self.last_preview_ref = selected.r#ref.clone();
        Cmd::msg(ThemePreviewMsg {
            theme_ref: selected.r#ref.clone(),
            original_ref: self.original_theme_ref.clone(),
        })
    }

    fn build_list(&self, content_width: i32) -> GroupedList {
        let mut gl = GroupedList::new();
        let has_builtin = self.filtered.iter().any(|t| t.is_builtin);

        let mut custom_sep_shown = false;
        for (i, theme) in self.filtered.iter().enumerate() {
            if !theme.is_builtin && !custom_sep_shown {
                if has_builtin {
                    gl.add_non_item(render_group_separator(
                        CUSTOM_THEMES_SEPARATOR_LABEL,
                        content_width,
                    ));
                }
                custom_sep_shown = true;
            }
            gl.add_item(self.render_theme(theme, i == self.core.selected, content_width));
        }
        gl
    }

    fn find_selected_line(&self) -> usize {
        self.build_list(0).line_for_item(self.core.selected)
    }

    fn render_theme(&self, theme: &ThemeChoice, selected: bool, max_width: i32) -> String {
        if max_width <= 0 {
            return String::new();
        }

        let st = styles::current();
        let (name_style, desc_style, default_badge_style, current_badge_style) = if selected {
            (
                st.palette_selected_action_style.clone(),
                st.palette_selected_desc_style.clone(),
                st.badge_default_style.clone().background(st.moby_blue),
                st.badge_current_style.clone().background(st.moby_blue),
            )
        } else {
            (
                st.palette_unselected_action_style.clone(),
                st.palette_unselected_desc_style.clone(),
                st.badge_default_style.clone(),
                st.badge_current_style.clone(),
            )
        };

        let desc = if theme.is_builtin {
            ""
        } else {
            theme
                .r#ref
                .strip_prefix(USER_THEME_PREFIX)
                .unwrap_or(&theme.r#ref)
        };

        let mut badge_width = 0i32;
        if theme.is_current {
            badge_width += lipgloss::width(" (current)") as i32;
        }
        if theme.is_default {
            badge_width += lipgloss::width(" (default)") as i32;
        }

        let separator_width = if desc.is_empty() {
            0
        } else {
            lipgloss::width(" • ") as i32
        };

        let mut max_name_width = max_width - badge_width;
        if !desc.is_empty() {
            let min_desc_width = (lipgloss::width(desc) as i32).min(10);
            max_name_width = max_width - badge_width - separator_width - min_desc_width;
        }

        let display_name = if lipgloss::width(&theme.name) as i32 > max_name_width {
            truncate_text(&theme.name, max_name_width.max(0) as isize)
        } else {
            theme.name.clone()
        };

        let mut name = name_style.render(&display_name);
        if theme.is_current {
            name.push_str(&current_badge_style.render(" (current)"));
        }
        if theme.is_default {
            name.push_str(&default_badge_style.render(" (default)"));
        }

        if !desc.is_empty() {
            let remaining_width = max_width - lipgloss::width(&name) as i32 - separator_width;
            if remaining_width > 0 {
                return format!(
                    "{name}{}",
                    desc_style.render(&format!(
                        " • {}",
                        truncate_text(desc, remaining_width as isize)
                    ))
                );
            }
        }
        name
    }

    fn filter_themes(&mut self) -> bool {
        let query = self.core.text_input.value().trim().to_lowercase();

        let prev_ref = self
            .filtered
            .get(self.core.selected)
            .map(|t| t.r#ref.clone())
            .unwrap_or_default();

        self.filtered.clear();
        for theme in &self.themes {
            let haystack = format!("{} {}", theme.name, theme.r#ref).to_lowercase();
            if query.is_empty() || haystack.contains(&query) {
                self.filtered.push(theme.clone());
            }
        }

        self.core.selected = 0;
        if !prev_ref.is_empty() {
            if let Some(i) = self.filtered.iter().position(|t| t.r#ref == prev_ref) {
                self.core.selected = i;
            }
        }
        self.core.scrollview.set_scroll_offset(0);

        let new_ref = self
            .filtered
            .get(self.core.selected)
            .map(|t| t.r#ref.as_str())
            .unwrap_or("");
        new_ref != prev_ref
    }
}

impl Sizeable for ThemePickerDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.core.set_size(width, height)
    }
}

impl Model for ThemePickerDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        let (handled, cmd) = self.core.scrollview.update(&msg);
        if handled {
            return cmd;
        }

        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        if msg.is::<ThemeChangedMsg>() {
            self.core.refresh_input_styles();
            return Cmd::none();
        }
        if msg.is::<PasteMsg>() {
            return self.handle_input_change(&msg);
        }
        if let Some(click) = msg.downcast_ref::<MouseClickMsg>() {
            let gl = self.build_list(0);
            let (dbl, changed) = self
                .core
                .handle_list_click(click, Some(&|line| gl.item_for_line(line)));
            if dbl {
                return self.handle_selection();
            }
            if changed {
                return self.emit_preview();
            }
            return Cmd::none();
        }
        if let Some(key) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(key);
            if !quit.is_none() {
                return quit;
            }
            if key::matches(key, &[&self.core.key_map.escape]) {
                return tea::sequence(vec![
                    close_dialog_cmd(),
                    Cmd::msg(ThemeCancelPreviewMsg {
                        original_ref: self.original_theme_ref.clone(),
                    }),
                ]);
            }
            if key::matches(key, &[&self.core.key_map.up]) {
                return self.navigate_and_preview(-1);
            }
            if key::matches(key, &[&self.core.key_map.down]) {
                return self.navigate_and_preview(1);
            }
            if key::matches(key, &[&self.core.key_map.enter]) {
                return self.handle_selection();
            }
            return self.handle_input_change(&msg);
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let (dialog_width, _, content_width) = self.core.dialog_size();
        self.core
            .text_input
            .set_width(content_width.max(0) as usize);

        let gl = self.build_list(content_width);
        self.core.update_scrollview_position();
        let len = gl.lines().len();
        self.core.scrollview.set_content(gl.into_lines(), len);

        let scrollable_content = if self.filtered.is_empty() {
            self.core
                .render_empty_state("No themes found", content_width)
        } else {
            self.core.scrollview.view()
        };

        let mut content = new_content(self.core.region_width(content_width));
        content
            .add_title("Select Theme")
            .add_space()
            .add_content(&self.core.text_input.view())
            .add_separator()
            .add_content(&scrollable_content)
            .add_space();
        let keys: Vec<String> = ["↑/↓", "navigate", "enter", "select", "esc", "cancel"]
            .into_iter()
            .map(String::from)
            .collect();
        content.add_help_keys(&keys);

        styles::current()
            .dialog_style
            .clone()
            .width(dialog_width.max(0) as usize)
            .render(&content.build())
    }
}

impl Dialog for ThemePickerDialog {
    fn position(&mut self) -> (i32, i32) {
        self.core.position()
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.core.scrollview)
    }
}
