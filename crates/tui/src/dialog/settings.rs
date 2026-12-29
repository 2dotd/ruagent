//! Port of `docker-agent/pkg/tui/dialog/settings.go`.

use std::any::Any;
use std::collections::HashMap;

use crate::ansi;
use crate::bubbles::key::{self, Binding};
use crate::components::scrollview;
use crate::components::toolcommon::truncate_text;
use crate::core::cmd_handler;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{
    close_dialog_cmd, handle_quit, help_keys_width, new_content, render_group_separator,
    render_help_keys, BaseDialog,
};
use crate::dialog::common::dialog::Dialog;
use crate::lipgloss::{self, Position, Style};
use crate::messages::{
    ApplySettingsMsg, CancelLayoutPreviewMsg, InterruptMode, LayoutSettings, OpenThemePickerMsg,
    Preferences, PreviewLayoutMsg, PreviewVisibleRepliesMsg, SectionSpacing, SendMode,
    SidebarInfoMode, SidebarPosition, VisibleReplies,
};
use crate::styles;
use crate::tea::{self, Cmd, KeyPressMsg, MouseButton, MouseClickMsg, Msg, WindowSizeMsg};

const SETTINGS_WIDTH_PERCENT: i32 = 95;
const SETTINGS_MIN_WIDTH: i32 = 60;
const SETTINGS_MAX_WIDTH: i32 = 128;
const SETTINGS_MAX_HEIGHT: i32 = 34;
const SETTINGS_CONTROLS_WIDTH: i32 = 72;
const SETTINGS_PREVIEW_GAP: usize = 3;
pub(crate) const PREVIEW_MAX_WIDTH: i32 = 44;
pub(crate) const PREVIEW_MIN_WIDTH: i32 = 24;
const DEFAULT_BACKGROUND_COMPACTION_THRESHOLD: i64 = 70;

pub(crate) const TAB_APPEARANCE: usize = 0;
pub(crate) const TAB_BEHAVIOR: usize = 1;
pub(crate) const TAB_NOTIFICATIONS: usize = 2;
pub(crate) const TAB_COUNT: usize = 3;

pub(crate) const SETTINGS_TAB_LABELS: [&str; TAB_COUNT] =
    ["Appearance", "Behavior", "Notifications"];

const VISIBLE_REPLIES_OPTIONS: [VisibleReplies; 4] = [
    VisibleReplies::Latest,
    VisibleReplies::Three,
    VisibleReplies::Five,
    VisibleReplies::All,
];

fn visible_replies_label(v: VisibleReplies) -> &'static str {
    match v {
        VisibleReplies::Latest => "Latest only",
        VisibleReplies::Three => "Last 3",
        VisibleReplies::Five => "Last 5",
        VisibleReplies::All => "All",
    }
}

pub(crate) const ROW_THEME: usize = 0;
pub(crate) const ROW_FADE_SCROLL_EDGES: usize = 1;
pub(crate) const ROW_POSITION: usize = 2;
pub(crate) const ROW_SPACING: usize = 3;
pub(crate) const ROW_INFO_MODE: usize = 4;
pub(crate) const ROW_SESSION_PATH: usize = 5;
pub(crate) const ROW_USAGE: usize = 6;
pub(crate) const ROW_AGENTS: usize = 7;
pub(crate) const ROW_ACTIVE_AGENTS: usize = 8;
pub(crate) const ROW_TOOLS: usize = 9;
pub(crate) const ROW_PLANS: usize = 10;
pub(crate) const ROW_TODOS: usize = 11;
pub(crate) const ROW_SPLIT_DIFF: usize = 12;
pub(crate) const ROW_EXPAND_THINKING: usize = 13;
pub(crate) const ROW_HIDE_TOOL_RESULTS: usize = 14;
pub(crate) const ROW_RENDER_IMAGES: usize = 15;
pub(crate) const ROW_SHOW_BANNER: usize = 16;
pub(crate) const ROW_HIDE_SINGLE_TAB: usize = 17;
pub(crate) const ROW_TOP_MARGIN: usize = 18;
pub(crate) const ROW_STICKY_USER_MESSAGE: usize = 19;
pub(crate) const APPEARANCE_ROW_COUNT: usize = 20;

pub(crate) const ROW_SEND_MODE: usize = 0;
pub(crate) const ROW_YOLO: usize = 1;
pub(crate) const ROW_RESTORE_TABS: usize = 2;
pub(crate) const ROW_SNAPSHOT: usize = 3;
pub(crate) const ROW_KEEP_AWAKE: usize = 4;
pub(crate) const ROW_CACHE_STABLE_PROMPTS: usize = 5;
pub(crate) const ROW_BACKGROUND_COMPACTION: usize = 6;
pub(crate) const ROW_BACKGROUND_COMPACTION_THRESHOLD: usize = 7;
pub(crate) const ROW_LEAN: usize = 8;
pub(crate) const ROW_COMPACT_WORK_LOG: usize = 9;
pub(crate) const ROW_VISIBLE_REPLIES: usize = 10;
pub(crate) const ROW_TAB_TITLE_LENGTH: usize = 11;
pub(crate) const ROW_INTERRUPT_CONFIRMATION: usize = 12;
pub(crate) const BEHAVIOR_ROW_COUNT: usize = 13;

pub(crate) const ROW_SOUND: usize = 0;
pub(crate) const ROW_SOUND_THRESHOLD: usize = 1;
pub(crate) const ROW_WARN_ON_CACHE_MISS: usize = 2;
pub(crate) const NOTIFICATIONS_ROW_COUNT: usize = 3;

pub(crate) const SIDEBAR_POSITIONS: [SidebarPosition; 4] = [
    SidebarPosition::Right,
    SidebarPosition::Left,
    SidebarPosition::Top,
    SidebarPosition::Bottom,
];

fn position_label(p: SidebarPosition) -> &'static str {
    match p {
        SidebarPosition::Right => "Right",
        SidebarPosition::Left => "Left",
        SidebarPosition::Top => "Top",
        SidebarPosition::Bottom => "Bottom",
    }
}

const SECTION_SPACINGS: [SectionSpacing; 3] = [
    SectionSpacing::Compact,
    SectionSpacing::Normal,
    SectionSpacing::Relaxed,
];

fn spacing_label(s: SectionSpacing) -> &'static str {
    match s {
        SectionSpacing::Compact => "Compact",
        SectionSpacing::Normal => "Normal",
        SectionSpacing::Relaxed => "Relaxed",
    }
}

const SIDEBAR_INFO_MODES: [SidebarInfoMode; 2] =
    [SidebarInfoMode::Compact, SidebarInfoMode::Detailed];

fn info_mode_label(m: SidebarInfoMode) -> &'static str {
    match m {
        SidebarInfoMode::Compact => "Compact",
        SidebarInfoMode::Detailed => "Detailed",
    }
}

const SEND_MODES: [SendMode; 2] = [SendMode::Steer, SendMode::Queue];

struct SendModeOption {
    mode: SendMode,
    label: &'static str,
    desc: &'static str,
}

const SEND_MODE_OPTIONS: [SendModeOption; 2] = [
    SendModeOption {
        mode: SendMode::Steer,
        label: "Steer",
        desc: "send to the working agent mid-turn",
    },
    SendModeOption {
        mode: SendMode::Queue,
        label: "Queue",
        desc: "hold until the current turn ends",
    },
];

const INTERRUPT_CONFIRMATION_MODES: [InterruptMode; 3] = [
    InterruptMode::Always,
    InterruptMode::DoubleTap,
    InterruptMode::None,
];

fn interrupt_confirmation_label(m: InterruptMode) -> &'static str {
    match m {
        InterruptMode::Always => "Always (confirm dialog)",
        InterruptMode::DoubleTap => "Double-tap (press Esc twice)",
        InterruptMode::None => "None (immediate)",
    }
}

struct SettingsKeyMap {
    close: Binding,
    next_tab: Binding,
    previous_tab: Binding,
    up: Binding,
    down: Binding,
    home: Binding,
    end: Binding,
    left: Binding,
    right: Binding,
    enter: Binding,
}

fn settings_keys() -> SettingsKeyMap {
    SettingsKeyMap {
        close: Binding::new().with_keys(&["esc", "q"]),
        next_tab: Binding::new().with_keys(&["tab"]),
        previous_tab: Binding::new().with_keys(&["shift+tab"]),
        up: Binding::new().with_keys(&["up", "k", "ctrl+k"]),
        down: Binding::new().with_keys(&["down", "j", "ctrl+j"]),
        home: Binding::new().with_keys(&["home", "g"]),
        end: Binding::new().with_keys(&["end", "G"]),
        left: Binding::new().with_keys(&["left", "h"]),
        right: Binding::new().with_keys(&["right", "l", "space"]),
        enter: Binding::new().with_keys(&["enter"]),
    }
}

/// Settings dialog (`settingsDialog`).
pub(crate) struct SettingsDialog {
    base: BaseDialog,
    pub(crate) original: Preferences,
    pub(crate) current: Preferences,
    pub(crate) show_visuals: bool,
    pub(crate) tab: usize,
    pub(crate) selected: [usize; TAB_COUNT],
    pub(crate) confirm_yolo: bool,
    preserve_body_scroll: bool,
    pub(crate) body: scrollview::Model,
    tab_spans: [[i32; 2]; TAB_COUNT],
    row_spans: HashMap<usize, [usize; 2]>,
    body_origin: [i32; 2],
    body_size: [i32; 2],
    keys: SettingsKeyMap,
}

/// Creates a new settings dialog (`NewSettingsDialog`).
pub fn new_settings_dialog(mut preferences: Preferences, show_visuals: bool) -> Box<dyn Dialog> {
    if preferences.tab_title_max_length <= 0 {
        preferences.tab_title_max_length = 20;
    }
    if preferences.background_compaction_threshold <= 0
        || preferences.background_compaction_threshold > 99
    {
        preferences.background_compaction_threshold = DEFAULT_BACKGROUND_COMPACTION_THRESHOLD;
    }
    if preferences.sound_threshold <= 0 {
        preferences.sound_threshold = 10;
    }

    Box::new(SettingsDialog {
        base: BaseDialog::new(),
        original: preferences.clone(),
        current: preferences,
        show_visuals,
        tab: TAB_APPEARANCE,
        selected: [0; TAB_COUNT],
        confirm_yolo: false,
        preserve_body_scroll: false,
        body: scrollview::Model::new()
            .with_key_map(None)
            .with_reserve_scrollbar_space(true),
        tab_spans: [[0; 2]; TAB_COUNT],
        row_spans: HashMap::new(),
        body_origin: [0; 2],
        body_size: [0; 2],
        keys: settings_keys(),
    })
}

pub(crate) struct SettingsContent {
    width: usize,
    group_spacing: usize,
    pub(crate) lines: Vec<String>,
    selected_start: usize,
    selected_end: usize,
    row_spans: HashMap<usize, [usize; 2]>,
}

impl SettingsContent {
    fn add_row(&mut self, row: usize, selected: usize, value: String) {
        let start = self.lines.len();
        let value = if row == selected {
            styles::current()
                .palette_selected_action_style
                .clone()
                .width(self.width)
                .render(&ansi::strip(&value))
        } else {
            value
        };
        self.lines.extend(value.split('\n').map(String::from));
        self.row_spans.insert(row, [start, self.lines.len()]);
        if row == selected {
            self.selected_start = start;
            self.selected_end = self.lines.len().saturating_sub(1);
        }
    }

    fn add_group(&mut self, label: &str, width: i32) {
        if !self.lines.is_empty() {
            self.lines
                .extend(std::iter::repeat(String::new()).take(self.group_spacing));
        }
        self.lines.push(ansi::truncate(
            &render_group_separator(label, width),
            width.max(0) as usize,
            "…",
        ));
    }
}

impl SettingsDialog {
    fn body_row_at(&self, x: i32, y: i32) -> Option<usize> {
        let (left, top) = (self.body_origin[0], self.body_origin[1]);
        if x < left || x >= left + self.body_size[0] || y < top || y >= top + self.body_size[1] {
            return None;
        }
        let line = self.body.scroll_offset() + (y - top) as usize;
        self.row_spans
            .iter()
            .find(|(_, span)| line >= span[0] && line < span[1])
            .map(|(&row, _)| row)
    }

    fn click_row(&mut self, row: usize) -> Cmd {
        let clickable =
            self.tab == TAB_BEHAVIOR && (row == ROW_COMPACT_WORK_LOG || row == ROW_VISIBLE_REPLIES);
        if !clickable || !self.selectable(self.tab, row) {
            return Cmd::none();
        }
        self.confirm_yolo = false;
        self.selected[self.tab] = row;
        self.change_value(1)
    }

    pub(crate) fn row_count(&self) -> usize {
        match self.tab {
            TAB_BEHAVIOR => BEHAVIOR_ROW_COUNT,
            TAB_NOTIFICATIONS => NOTIFICATIONS_ROW_COUNT,
            _ => APPEARANCE_ROW_COUNT,
        }
    }

    pub(crate) fn selectable(&self, tab: usize, row: usize) -> bool {
        if tab == TAB_APPEARANCE && !self.show_visuals && (ROW_POSITION..=ROW_TODOS).contains(&row)
        {
            return false;
        }
        if tab == TAB_APPEARANCE && row == ROW_ACTIVE_AGENTS && self.current.layout.hide_agents {
            return false;
        }
        if tab == TAB_NOTIFICATIONS && row == ROW_SOUND_THRESHOLD && !self.current.sound {
            return false;
        }
        true
    }

    pub(crate) fn move_selection(&mut self, delta: isize) {
        let count = self.row_count() as isize;
        let mut next = self.selected[self.tab] as isize + delta;
        while next >= 0 && next < count {
            if self.selectable(self.tab, next as usize) {
                self.selected[self.tab] = next as usize;
                return;
            }
            next += delta;
        }
    }

    fn handle_key(&mut self, msg: &KeyPressMsg) -> Cmd {
        if key::matches(msg, &[&self.keys.close]) {
            return self.cancel();
        }
        if key::matches(msg, &[&self.keys.next_tab]) {
            self.confirm_yolo = false;
            self.tab = (self.tab + 1) % TAB_COUNT;
            return Cmd::none();
        }
        if key::matches(msg, &[&self.keys.previous_tab]) {
            self.confirm_yolo = false;
            self.tab = (self.tab + TAB_COUNT - 1) % TAB_COUNT;
            return Cmd::none();
        }
        if key::matches(msg, &[&self.keys.up]) {
            self.confirm_yolo = false;
            self.move_selection(-1);
            return Cmd::none();
        }
        if key::matches(msg, &[&self.keys.down]) {
            self.confirm_yolo = false;
            self.move_selection(1);
            return Cmd::none();
        }
        if key::matches(msg, &[&self.keys.home]) {
            self.selected[self.tab] = 0;
            return Cmd::none();
        }
        if key::matches(msg, &[&self.keys.end]) {
            let last = self.row_count().saturating_sub(1);
            self.selected[self.tab] = last;
            if !self.selectable(self.tab, last) {
                self.move_selection(-1);
            }
            return Cmd::none();
        }
        if key::matches(msg, &[&self.keys.left]) {
            return self.change_value(-1);
        }
        if key::matches(msg, &[&self.keys.right]) {
            return self.change_value(1);
        }
        if key::matches(msg, &[&self.keys.enter]) {
            if self.tab == TAB_APPEARANCE && self.selected[self.tab] == ROW_THEME {
                return cmd_handler(OpenThemePickerMsg);
            }
            if self.tab == TAB_BEHAVIOR && self.selected[self.tab] == ROW_YOLO && !self.current.yolo
            {
                return self.change_value(1);
            }
            return self.apply();
        }
        Cmd::none()
    }

    fn change_value(&mut self, delta: isize) -> Cmd {
        match self.tab {
            TAB_APPEARANCE => {
                let row = self.selected[self.tab];
                match row {
                    ROW_THEME if delta > 0 => {
                        return cmd_handler(OpenThemePickerMsg);
                    }
                    ROW_FADE_SCROLL_EDGES => {
                        self.current.fade_scroll_edges = !self.current.fade_scroll_edges;
                    }
                    ROW_POSITION => {
                        self.current.layout.sidebar_position = cycle_value(
                            &SIDEBAR_POSITIONS,
                            self.current.layout.sidebar_position,
                            delta,
                        );
                    }
                    ROW_SPACING => {
                        self.current.layout.section_spacing = cycle_value(
                            &SECTION_SPACINGS,
                            self.current.layout.section_spacing,
                            delta,
                        );
                    }
                    ROW_INFO_MODE => {
                        self.current.layout.sidebar_info_mode = cycle_value(
                            &SIDEBAR_INFO_MODES,
                            self.current.layout.sidebar_info_mode,
                            delta,
                        );
                    }
                    ROW_SESSION_PATH => {
                        self.current.layout.hide_session_path =
                            !self.current.layout.hide_session_path;
                    }
                    ROW_USAGE => {
                        self.current.layout.hide_usage = !self.current.layout.hide_usage;
                    }
                    ROW_AGENTS => {
                        self.current.layout.hide_agents = !self.current.layout.hide_agents;
                    }
                    ROW_ACTIVE_AGENTS if !self.current.layout.hide_agents => {
                        self.current.layout.active_agents_only =
                            !self.current.layout.active_agents_only;
                    }
                    ROW_TOOLS => {
                        self.current.layout.hide_tools = !self.current.layout.hide_tools;
                    }
                    ROW_PLANS => {
                        self.current.layout.show_plans = !self.current.layout.show_plans;
                    }
                    ROW_TODOS => {
                        self.current.layout.hide_todos = !self.current.layout.hide_todos;
                    }
                    ROW_SPLIT_DIFF => {
                        self.current.split_diff_view = !self.current.split_diff_view;
                    }
                    ROW_EXPAND_THINKING => {
                        self.current.expand_thinking = !self.current.expand_thinking;
                    }
                    ROW_HIDE_TOOL_RESULTS => {
                        self.current.hide_tool_results = !self.current.hide_tool_results;
                    }
                    ROW_STICKY_USER_MESSAGE => {
                        self.current.sticky_user_message = !self.current.sticky_user_message;
                    }
                    ROW_RENDER_IMAGES => {
                        self.current.render_images = !self.current.render_images;
                    }
                    ROW_SHOW_BANNER => {
                        self.current.show_banner = !self.current.show_banner;
                    }
                    ROW_HIDE_SINGLE_TAB => {
                        self.current.hide_single_tab = !self.current.hide_single_tab;
                    }
                    ROW_TOP_MARGIN => {
                        self.current.top_margin = !self.current.top_margin;
                    }
                    _ => {}
                }
                if (ROW_POSITION..=ROW_TODOS).contains(&row) {
                    return cmd_handler(PreviewLayoutMsg {
                        layout: self.current.layout,
                    });
                }
            }
            TAB_BEHAVIOR => match self.selected[self.tab] {
                ROW_SEND_MODE => {
                    self.current.send_mode =
                        cycle_value(&SEND_MODES, self.current.send_mode, delta);
                }
                ROW_YOLO => {
                    if self.current.yolo {
                        self.current.yolo = false;
                        self.confirm_yolo = false;
                    } else if self.confirm_yolo {
                        self.current.yolo = true;
                        self.confirm_yolo = false;
                    } else {
                        self.confirm_yolo = true;
                    }
                }
                ROW_RESTORE_TABS => {
                    self.current.restore_tabs = !self.current.restore_tabs;
                }
                ROW_KEEP_AWAKE => {
                    self.current.keep_awake = !self.current.keep_awake;
                }
                ROW_SNAPSHOT => {
                    self.current.snapshot = !self.current.snapshot;
                }
                ROW_BACKGROUND_COMPACTION => {
                    self.current.background_compaction = !self.current.background_compaction;
                }
                ROW_BACKGROUND_COMPACTION_THRESHOLD => {
                    self.current.background_compaction_threshold = step_value(
                        self.current.background_compaction_threshold,
                        delta,
                        1,
                        1,
                        99,
                    );
                }
                ROW_CACHE_STABLE_PROMPTS => {
                    self.current.cache_stable_prompts = !self.current.cache_stable_prompts;
                }
                ROW_LEAN => {
                    self.current.lean = !self.current.lean;
                }
                ROW_COMPACT_WORK_LOG => {
                    self.current.compact_work_log = !self.current.compact_work_log;
                }
                ROW_VISIBLE_REPLIES => {
                    self.current.visible_replies = cycle_value(
                        &VISIBLE_REPLIES_OPTIONS,
                        self.current.visible_replies,
                        delta,
                    );
                    return cmd_handler(PreviewVisibleRepliesMsg {
                        policy: self.current.visible_replies,
                    });
                }
                ROW_TAB_TITLE_LENGTH => {
                    self.current.tab_title_max_length =
                        step_value(self.current.tab_title_max_length, delta, 1, 5, 100);
                }
                ROW_INTERRUPT_CONFIRMATION => {
                    self.current.interrupt_confirmation = cycle_value(
                        &INTERRUPT_CONFIRMATION_MODES,
                        self.current.interrupt_confirmation,
                        delta,
                    );
                }
                _ => {}
            },
            TAB_NOTIFICATIONS => match self.selected[self.tab] {
                ROW_SOUND => {
                    self.current.sound = !self.current.sound;
                    if !self.current.sound && self.selected[self.tab] == ROW_SOUND_THRESHOLD {
                        self.selected[self.tab] = ROW_SOUND;
                    }
                }
                ROW_SOUND_THRESHOLD if self.current.sound => {
                    self.current.sound_threshold =
                        step_value(self.current.sound_threshold, delta, 1, 1, 300);
                }
                ROW_WARN_ON_CACHE_MISS => {
                    self.current.warn_on_cache_miss = !self.current.warn_on_cache_miss;
                }
                _ => {}
            },
            _ => {}
        }
        Cmd::none()
    }

    fn apply(&self) -> Cmd {
        if self.current == self.original {
            return close_dialog_cmd();
        }
        tea::sequence(vec![
            close_dialog_cmd(),
            cmd_handler(ApplySettingsMsg {
                preferences: self.current.clone(),
            }),
        ])
    }

    fn cancel(&self) -> Cmd {
        if self.current.layout == self.original.layout
            && self.current.visible_replies == self.original.visible_replies
        {
            return close_dialog_cmd();
        }
        tea::sequence(vec![
            close_dialog_cmd(),
            cmd_handler(CancelLayoutPreviewMsg {
                original: self.original.layout,
                original_visible_replies: self.original.visible_replies,
            }),
        ])
    }

    fn render_tab_bar(&mut self, width: i32) -> String {
        let st = styles::current();
        let mut labels: [String; TAB_COUNT] = SETTINGS_TAB_LABELS.map(String::from);
        let mut separator = "  ·  ";
        if lipgloss::width(&labels.join(separator)) + 2 * TAB_COUNT > width.max(0) as usize {
            labels = ["App", "Beh", "Notif"].map(String::from);
            separator = " · ";
        } else {
            for l in &mut labels {
                *l = format!(" {l} ");
            }
        }
        let bar_width = lipgloss::width(&labels.join(separator)) as i32;
        let mut x = ((width - bar_width) / 2).max(0);
        let sep_w = lipgloss::width(separator) as i32;
        let mut tabs = Vec::with_capacity(TAB_COUNT);
        for (i, label) in labels.iter().enumerate() {
            let style = if i == self.tab {
                &st.palette_selected_action_style
            } else {
                &st.muted_style
            };
            let lw = lipgloss::width(label) as i32;
            self.tab_spans[i] = [x, width.min(x + lw)];
            x += lw + sep_w;
            tabs.push(style.render(label));
        }
        let joined = ansi::truncate(&tabs.join(separator), width.max(0) as usize, "…");
        lipgloss::place_horizontal(width.max(0) as usize, Position::Center, &joined, " ", None)
    }

    pub(crate) fn render_body(&self, width: usize) -> SettingsContent {
        for spacing in [2usize, 1usize] {
            let mut content = SettingsContent {
                width,
                group_spacing: spacing,
                lines: Vec::new(),
                selected_start: 0,
                selected_end: 0,
                row_spans: HashMap::new(),
            };
            match self.tab {
                TAB_BEHAVIOR => self.render_behavior_tab(&mut content, width as i32),
                TAB_NOTIFICATIONS => self.render_notifications_tab(&mut content, width as i32),
                _ => self.render_appearance_tab(&mut content, width as i32),
            }
            if content.lines.len() <= self.body.visible_height() || spacing == 1 {
                return content;
            }
        }
        SettingsContent {
            width,
            group_spacing: 1,
            lines: Vec::new(),
            selected_start: 0,
            selected_end: 0,
            row_spans: HashMap::new(),
        }
    }

    fn render_appearance_tab(&self, content: &mut SettingsContent, width: i32) {
        let sel = self.selected[self.tab];
        let mut theme = styles::get_persisted_theme_ref();
        if theme.is_empty() {
            theme = styles::DEFAULT_THEME_REF.to_string();
        }
        content.add_row(
            ROW_THEME,
            sel,
            self.render_selector_row(ROW_THEME, "Theme", &theme, width),
        );
        content.add_row(
            ROW_FADE_SCROLL_EDGES,
            sel,
            self.render_toggle_row(
                ROW_FADE_SCROLL_EDGES,
                "Fade scroll edges",
                self.current.fade_scroll_edges,
                width,
            ),
        );
        if self.show_visuals {
            content.add_group("Sidebar layout", width);
            content.add_row(
                ROW_POSITION,
                sel,
                self.render_selector_row(
                    ROW_POSITION,
                    "Sidebar position",
                    position_label(self.current.layout.sidebar_position),
                    width,
                ),
            );
            content.add_row(
                ROW_SPACING,
                sel,
                self.render_selector_row(
                    ROW_SPACING,
                    "Section spacing",
                    spacing_label(self.current.layout.section_spacing),
                    width,
                ),
            );
            content.add_row(
                ROW_INFO_MODE,
                sel,
                self.render_selector_row(
                    ROW_INFO_MODE,
                    "Sidebar info mode",
                    info_mode_label(self.current.layout.sidebar_info_mode),
                    width,
                ),
            );
            content.add_group("Sidebar sections", width);
            content.add_row(
                ROW_SESSION_PATH,
                sel,
                self.render_toggle_row(
                    ROW_SESSION_PATH,
                    "Session path",
                    !self.current.layout.hide_session_path,
                    width,
                ),
            );
            content.add_row(
                ROW_USAGE,
                sel,
                self.render_toggle_row(
                    ROW_USAGE,
                    "Token usage",
                    !self.current.layout.hide_usage,
                    width,
                ),
            );
            content.add_row(
                ROW_AGENTS,
                sel,
                self.render_toggle_row(
                    ROW_AGENTS,
                    "Agents",
                    !self.current.layout.hide_agents,
                    width,
                ),
            );
            content.add_row(
                ROW_ACTIVE_AGENTS,
                sel,
                self.render_nested_toggle_row(
                    ROW_ACTIVE_AGENTS,
                    "Active agents only",
                    self.current.layout.active_agents_only,
                    self.current.layout.hide_agents,
                    width,
                ),
            );
            content.add_row(
                ROW_TOOLS,
                sel,
                self.render_toggle_row(ROW_TOOLS, "Tools", !self.current.layout.hide_tools, width),
            );
            content.add_row(
                ROW_PLANS,
                sel,
                self.render_toggle_row(ROW_PLANS, "Plans", self.current.layout.show_plans, width),
            );
            content.add_row(
                ROW_TODOS,
                sel,
                self.render_toggle_row(ROW_TODOS, "Todos", !self.current.layout.hide_todos, width),
            );
        }
        content.add_group("Chat display", width);
        content.add_row(
            ROW_SPLIT_DIFF,
            sel,
            self.render_toggle_row(
                ROW_SPLIT_DIFF,
                "Split diff view",
                self.current.split_diff_view,
                width,
            ),
        );
        content.add_row(
            ROW_EXPAND_THINKING,
            sel,
            self.render_toggle_row(
                ROW_EXPAND_THINKING,
                "Expand thinking by default",
                self.current.expand_thinking,
                width,
            ),
        );
        content.add_row(
            ROW_HIDE_TOOL_RESULTS,
            sel,
            self.render_toggle_row(
                ROW_HIDE_TOOL_RESULTS,
                "Hide tool results by default",
                self.current.hide_tool_results,
                width,
            ),
        );
        content.add_row(
            ROW_RENDER_IMAGES,
            sel,
            self.render_toggle_row(
                ROW_RENDER_IMAGES,
                "Render images",
                self.current.render_images,
                width,
            ),
        );
        content.add_row(
            ROW_SHOW_BANNER,
            sel,
            self.render_toggle_row(
                ROW_SHOW_BANNER,
                "Show startup banner",
                self.current.show_banner,
                width,
            ),
        );
        content.add_row(
            ROW_HIDE_SINGLE_TAB,
            sel,
            self.render_toggle_row(
                ROW_HIDE_SINGLE_TAB,
                "Hide tabs when only one session is open",
                self.current.hide_single_tab,
                width,
            ),
        );
        content.add_row(
            ROW_TOP_MARGIN,
            sel,
            self.render_toggle_row(
                ROW_TOP_MARGIN,
                "Show top margin",
                self.current.top_margin,
                width,
            ),
        );
        content.add_row(
            ROW_STICKY_USER_MESSAGE,
            sel,
            self.render_toggle_row(
                ROW_STICKY_USER_MESSAGE,
                "Pin user message",
                self.current.sticky_user_message,
                width,
            ),
        );
    }

    fn render_preview(&self) -> String {
        let st = styles::current();
        let mut c = new_content(PREVIEW_MAX_WIDTH);
        c.add_content(&st.highlight_white_style.render("Layout preview"))
            .add_space()
            .add_content(&render_layout_preview(
                self.current.layout,
                PREVIEW_MAX_WIDTH,
            ))
            .add_space()
            .add_content(&st.muted_style.render("Layout changes preview immediately."));
        c.build()
    }

    fn render_behavior_tab(&self, content: &mut SettingsContent, width: i32) {
        let sel = self.selected[self.tab];
        content.add_group("While agent is working", width);
        let mut options = Vec::with_capacity(SEND_MODE_OPTIONS.len());
        let mut option_start = 0usize;
        let mut option_end = 0usize;
        for opt in &SEND_MODE_OPTIONS {
            let rendered = self.render_send_mode_option(opt, width);
            if self.current.send_mode == opt.mode {
                option_start = if options.is_empty() {
                    0
                } else {
                    lipgloss::height(&options.join("\n"))
                };
                option_end = option_start + lipgloss::height(&rendered) - 1;
            }
            options.push(rendered);
        }
        content.add_row(ROW_SEND_MODE, sel, options.join("\n"));
        if sel == ROW_SEND_MODE {
            let start = content.selected_start;
            content.selected_start = start + option_start;
            content.selected_end = start + option_end;
        }

        content.add_group("Tool approval", width);
        content.add_row(
            ROW_YOLO,
            sel,
            self.render_toggle_row(
                ROW_YOLO,
                "Auto-approve tools by default",
                self.current.yolo,
                width,
            ),
        );

        content.add_group("Session defaults", width);
        content.add_row(
            ROW_RESTORE_TABS,
            sel,
            self.render_toggle_row(
                ROW_RESTORE_TABS,
                "Restore tabs on launch",
                self.current.restore_tabs,
                width,
            ),
        );
        content.add_row(
            ROW_SNAPSHOT,
            sel,
            self.render_toggle_row(
                ROW_SNAPSHOT,
                "Automatic snapshots",
                self.current.snapshot,
                width,
            ),
        );
        content.add_row(
            ROW_KEEP_AWAKE,
            sel,
            self.render_toggle_row(
                ROW_KEEP_AWAKE,
                "Keep machine awake (next agent run)",
                self.current.keep_awake,
                width,
            ),
        );
        content.add_row(
            ROW_CACHE_STABLE_PROMPTS,
            sel,
            self.render_toggle_row(
                ROW_CACHE_STABLE_PROMPTS,
                "Cache-stable dynamic prompts",
                self.current.cache_stable_prompts,
                width,
            ),
        );
        content.add_row(
            ROW_BACKGROUND_COMPACTION,
            sel,
            self.render_toggle_row(
                ROW_BACKGROUND_COMPACTION,
                "Background compaction",
                self.current.background_compaction,
                width,
            ),
        );
        content.add_row(
            ROW_BACKGROUND_COMPACTION_THRESHOLD,
            sel,
            self.render_stepper_row(
                ROW_BACKGROUND_COMPACTION_THRESHOLD,
                "Background compaction threshold",
                self.current.background_compaction_threshold,
                "%",
                width,
                false,
            ),
        );
        content.add_row(
            ROW_LEAN,
            sel,
            self.render_toggle_row(ROW_LEAN, "Lean UI by default", self.current.lean, width),
        );
        content.add_row(
            ROW_COMPACT_WORK_LOG,
            sel,
            self.render_toggle_row(
                ROW_COMPACT_WORK_LOG,
                "Compact work log",
                self.current.compact_work_log,
                width,
            ),
        );
        content.add_row(
            ROW_VISIBLE_REPLIES,
            sel,
            self.render_selector_row(
                ROW_VISIBLE_REPLIES,
                "Visible replies",
                visible_replies_label(self.current.visible_replies),
                width,
            ),
        );
        content.add_row(
            ROW_TAB_TITLE_LENGTH,
            sel,
            self.render_stepper_row(
                ROW_TAB_TITLE_LENGTH,
                "Tab title max length",
                self.current.tab_title_max_length,
                "chars",
                width,
                false,
            ),
        );

        content.add_group("Interrupts", width);
        content.add_row(
            ROW_INTERRUPT_CONFIRMATION,
            sel,
            self.render_selector_row(
                ROW_INTERRUPT_CONFIRMATION,
                "Interrupt confirmation",
                interrupt_confirmation_label(self.current.interrupt_confirmation),
                width,
            ),
        );
    }

    fn render_notifications_tab(&self, content: &mut SettingsContent, width: i32) {
        let sel = self.selected[self.tab];
        content.add_group("Completion sound", width);
        content.add_row(
            ROW_SOUND,
            sel,
            self.render_toggle_row(
                ROW_SOUND,
                "Sound on task completion",
                self.current.sound,
                width,
            ),
        );
        content.add_row(
            ROW_SOUND_THRESHOLD,
            sel,
            self.render_stepper_row(
                ROW_SOUND_THRESHOLD,
                "Sound threshold",
                self.current.sound_threshold,
                "seconds",
                width,
                !self.current.sound,
            ),
        );
        content.add_group("Cache warnings", width);
        content.add_row(
            ROW_WARN_ON_CACHE_MISS,
            sel,
            self.render_toggle_row(
                ROW_WARN_ON_CACHE_MISS,
                "Warn when a turn misses the cache",
                self.current.warn_on_cache_miss,
                width,
            ),
        );
    }

    fn render_footer(&self, width: i32, max_height: usize) -> String {
        let mut enter = "apply";
        let mut detail = "";
        if self.tab == TAB_APPEARANCE {
            match self.selected[self.tab] {
                ROW_THEME => {
                    enter = "open";
                }
                ROW_POSITION..=ROW_TODOS => {
                    detail = "Layout previews live. Esc restores the previous layout.";
                }
                _ => {}
            }
        }
        if self.tab == TAB_BEHAVIOR {
            match self.selected[self.tab] {
                ROW_YOLO => {
                    detail = "Auto-approve lets tools run without confirmation.";
                    if !self.current.yolo {
                        enter = "confirm";
                    }
                }
                ROW_RESTORE_TABS | ROW_LEAN => {
                    detail = "Takes effect on the next launch.";
                }
                _ => {}
            }
        }
        if self.confirm_yolo {
            detail = "Tools run without confirmation. Press again to enable.";
        }

        let st = styles::current();
        let detail_style = if self.confirm_yolo {
            &st.warning_style
        } else {
            &st.muted_style
        };

        let all_bindings = vec![
            "↑↓".to_string(),
            "move".to_string(),
            "←→/space".to_string(),
            "change".to_string(),
            "tab".to_string(),
            "category".to_string(),
            "enter".to_string(),
            enter.to_string(),
            "esc".to_string(),
            "cancel".to_string(),
        ];
        let bindings = if help_keys_width(&all_bindings) > width {
            &all_bindings[4..]
        } else {
            &all_bindings[..]
        };

        let mut actions = render_settings_help(width, bindings);
        let mut detail_rendered = if !detail.is_empty() {
            detail_style.render(&lipgloss::wrap(detail, width.max(0) as usize, ""))
        } else {
            String::new()
        };

        let mut parts: Vec<String> = if detail_rendered.is_empty() {
            vec![String::new(), actions.clone()]
        } else {
            vec![String::new(), detail_rendered.clone(), actions.clone()]
        };

        if lipgloss::height(&parts.join("\n")) > max_height && !self.confirm_yolo {
            parts = vec![String::new(), actions.clone()];
        }
        if lipgloss::height(&parts.join("\n")) > max_height {
            let short = [
                "enter".to_string(),
                enter.to_string(),
                "esc".to_string(),
                "cancel".to_string(),
            ];
            actions = render_settings_help(width, &short);
            parts = if detail_rendered.is_empty() {
                vec![actions.clone()]
            } else {
                vec![detail_rendered, actions]
            };
        }
        if self.confirm_yolo && lipgloss::height(&parts.join("\n")) > max_height {
            detail_rendered = detail_style.render(&lipgloss::wrap(
                "No confirmation. Press again to enable.",
                width.max(0) as usize,
                "",
            ));
            let esc = ["esc".to_string(), "cancel".to_string()];
            parts = vec![detail_rendered, render_settings_help(width, &esc)];
        }
        parts.join("\n")
    }

    fn render_send_mode_option(&self, opt: &SendModeOption, width: i32) -> String {
        let st = styles::current();
        let mut glyph = "○";
        let mut prefix = String::from("  ");
        let mut label_style = st.base_style.clone();
        let mut glyph_style = st.secondary_style.clone();

        if self.current.send_mode == opt.mode {
            glyph = "●";
            glyph_style = glyph_style.foreground(st.success);
            if self.selected[self.tab] == ROW_SEND_MODE {
                prefix = st.highlight_white_style.render("› ");
                label_style = st.palette_selected_action_style.clone();
            }
        }
        let label = format!(
            "{prefix}{} {}",
            glyph_style.render(glyph),
            label_style.render(opt.label)
        );
        if width >= 52 {
            return format!(
                "{label}{}",
                st.muted_style.render(&format!("  {}", opt.desc))
            );
        }
        let wrapped = lipgloss::wrap(opt.desc, (width - 4).max(1) as usize, "");
        format!(
            "{label}\n    {}",
            st.muted_style.render(&wrapped.replace('\n', "\n    "))
        )
    }

    pub(crate) fn render_selector_row(
        &self,
        row: usize,
        label: &str,
        value_label: &str,
        width: i32,
    ) -> String {
        let st = styles::current();
        let (label_style, value_style, prefix) = if self.selected[self.tab] == row {
            (
                &st.palette_selected_action_style,
                &st.highlight_white_style,
                st.highlight_white_style.render("› "),
            )
        } else {
            (&st.base_style, &st.secondary_style, "  ".to_string())
        };
        let left = format!("{prefix}{}", label_style.render(label));
        let value = value_style.render(&format!("‹ {value_label} ›"));
        let lw = lipgloss::width(&left) as i32;
        let vw = lipgloss::width(&value) as i32;
        if lw + vw < width {
            return format!("{left}{}{value}", " ".repeat((width - lw - vw) as usize));
        }
        let w = width.max(0) as usize;
        let vw_wrap = (width - 2).max(1) as usize;
        format!(
            "{}\n  {}",
            lipgloss::wrap(&left, w, ""),
            lipgloss::wrap(&value, vw_wrap, "").replace('\n', "\n  ")
        )
    }

    fn render_stepper_row(
        &self,
        row: usize,
        label: &str,
        value: i64,
        unit: &str,
        width: i32,
        disabled: bool,
    ) -> String {
        let result = self.render_selector_row(row, label, &format!("{value} {unit}"), width);
        if disabled {
            styles::current().muted_style.render(&ansi::strip(&result))
        } else {
            result
        }
    }

    fn render_toggle_row(&self, row: usize, label: &str, enabled: bool, width: i32) -> String {
        let st = styles::current();
        let check = if enabled { "[x]" } else { "[ ]" };
        let (label_style, mut check_style, prefix) = if self.selected[self.tab] == row {
            (
                &st.palette_selected_action_style,
                st.highlight_white_style.clone(),
                st.highlight_white_style.render("› "),
            )
        } else {
            (&st.base_style, st.secondary_style.clone(), "  ".to_string())
        };
        if enabled {
            check_style = check_style.foreground(st.success);
        }
        let wrapped = lipgloss::wrap(&label_style.render(label), (width - 6).max(1) as usize, "")
            .replace('\n', "\n      ");
        format!("{prefix}{} {wrapped}", check_style.render(check))
    }

    fn render_nested_toggle_row(
        &self,
        row: usize,
        label: &str,
        enabled: bool,
        disabled: bool,
        width: i32,
    ) -> String {
        let inner = self
            .render_toggle_row(row, label, enabled, width - 2)
            .replace('\n', "\n  ");
        let result = format!("  {inner}");
        if disabled {
            styles::current().muted_style.render(&ansi::strip(&result))
        } else {
            result
        }
    }
}

fn cycle_value<T: PartialEq + Copy>(values: &[T], current: T, delta: isize) -> T {
    let idx = values.iter().position(|&v| v == current).unwrap_or(0) as isize;
    let n = values.len() as isize;
    values[((idx + delta).rem_euclid(n)) as usize]
}

pub(crate) fn step_value(current: i64, delta: isize, step: i64, minimum: i64, maximum: i64) -> i64 {
    (current + (delta as i64) * step).clamp(minimum, maximum)
}

fn render_settings_help(width: i32, bindings: &[String]) -> String {
    let mut lines = Vec::new();
    let mut row: Vec<String> = Vec::new();
    for pair in bindings.chunks(2) {
        let mut next = row.clone();
        next.extend_from_slice(pair);
        if !row.is_empty() && help_keys_width(&next) > width {
            lines.push(render_help_keys(width, &row));
            row = pair.to_vec();
        } else {
            row = next;
        }
    }
    lines.push(render_help_keys(width, &row));
    lines.join("\n")
}

pub(crate) fn visible_section_labels(s: LayoutSettings) -> Vec<&'static str> {
    let session_label = if s.hide_session_path {
        "session"
    } else {
        "session/path"
    };
    let mut labels = vec![session_label];
    if !s.hide_usage {
        labels.push("usage");
    }
    if !s.hide_agents {
        labels.push("agents");
    }
    if !s.hide_tools {
        labels.push("tools");
    }
    if !s.hide_todos {
        labels.push("todos");
    }
    if s.show_plans {
        labels.push("plans");
    }
    labels
}

pub(crate) fn render_layout_preview(s: LayoutSettings, max_width: i32) -> String {
    let width = max_width.clamp(PREVIEW_MIN_WIDTH, PREVIEW_MAX_WIDTH);
    match s.sidebar_position {
        SidebarPosition::Left => render_side_preview(s, width, true),
        SidebarPosition::Top => render_band_preview(s, width, false),
        SidebarPosition::Bottom => render_band_preview(s, width, true),
        SidebarPosition::Right => render_side_preview(s, width, false),
    }
}

fn preview_border(text: &str) -> String {
    styles::current().fading_style.render(text)
}

fn preview_label_cell(label: &str, width: usize, style: &Style) -> String {
    let label = truncate_text(label, width.saturating_sub(1) as isize);
    let cell = format!(" {}", style.render(&label));
    let w = lipgloss::width(&cell);
    format!("{cell}{}", " ".repeat(width.saturating_sub(w)))
}

fn preview_centered_cell(label: &str, width: usize, style: &Style) -> String {
    lipgloss::place_horizontal(width, Position::Center, &style.render(label), " ", None)
}

fn render_side_preview(s: LayoutSettings, width: i32, on_left: bool) -> String {
    let st = styles::current();
    let inner = (width - 2).max(0) as usize;
    let side_w = (inner / 3).max(9);
    let chat_w = inner.saturating_sub(side_w + 1);
    let labels = visible_section_labels(s);
    let content_rows = labels.len().max(5);
    let section_style = &st.tab_accent_style;

    let hbar_chat = "─".repeat(chat_w);
    let hbar_side = "─".repeat(side_w);
    let hbar_full = "─".repeat(inner);

    let mut lines = Vec::new();
    if on_left {
        lines.push(preview_border(&format!("╭{hbar_side}┬{hbar_chat}╮")));
    } else {
        lines.push(preview_border(&format!("╭{hbar_chat}┬{hbar_side}╮")));
    }

    let v = preview_border("│");
    for i in 0..content_rows {
        let side = if i < labels.len() {
            preview_label_cell(labels[i], side_w, section_style)
        } else {
            " ".repeat(side_w)
        };
        let chat = if i == content_rows / 2 {
            preview_centered_cell("chat", chat_w, &st.secondary_style)
        } else {
            " ".repeat(chat_w)
        };
        if on_left {
            lines.push(format!("{v}{side}{v}{chat}{v}"));
        } else {
            lines.push(format!("{v}{chat}{v}{side}{v}"));
        }
    }

    if on_left {
        lines.push(preview_border(&format!("├{hbar_side}┴{hbar_chat}┤")));
    } else {
        lines.push(preview_border(&format!("├{hbar_chat}┴{hbar_side}┤")));
    }
    lines.push(format!(
        "{v}{}{v}",
        preview_label_cell("input", inner, &st.secondary_style)
    ));
    lines.push(preview_border(&format!("╰{hbar_full}╯")));
    lines.join("\n")
}

fn render_band_preview(s: LayoutSettings, width: i32, bottom: bool) -> String {
    let st = styles::current();
    let inner = (width - 2).max(0) as usize;
    const CHAT_ROWS: usize = 3;

    let band = preview_label_cell(
        &visible_section_labels(s).join(" · "),
        inner,
        &st.tab_accent_style,
    );
    let hbar_full = "─".repeat(inner);
    let v = preview_border("│");

    let mut chat_lines = Vec::with_capacity(CHAT_ROWS);
    for i in 0..CHAT_ROWS {
        if i == CHAT_ROWS / 2 {
            chat_lines.push(format!(
                "{v}{}{v}",
                preview_centered_cell("chat", inner, &st.secondary_style)
            ));
        } else {
            chat_lines.push(format!("{v}{}{v}", " ".repeat(inner)));
        }
    }

    let mut lines = vec![preview_border(&format!("╭{hbar_full}╮"))];
    if bottom {
        lines.extend(chat_lines);
        lines.push(preview_border(&format!("├{hbar_full}┤")));
        lines.push(format!("{v}{band}{v}"));
    } else {
        lines.push(format!("{v}{band}{v}"));
        lines.push(preview_border(&format!("├{hbar_full}┤")));
        lines.extend(chat_lines);
    }
    lines.push(preview_border(&format!("├{hbar_full}┤")));
    lines.push(format!(
        "{v}{}{v}",
        preview_label_cell("input", inner, &st.secondary_style)
    ));
    lines.push(preview_border(&format!("╰{hbar_full}╯")));
    lines.join("\n")
}

fn centered_offset(outer: i32, w: i32) -> i32 {
    let gap = outer - w;
    if gap <= 0 {
        return 0;
    }
    gap - ((gap as f64) * 0.5).round() as i32
}

impl Sizeable for SettingsDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for SettingsDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        let (handled, cmd) = self.body.update(&msg);
        if handled {
            self.preserve_body_scroll = true;
            return cmd;
        }

        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            self.preserve_body_scroll = false;
            return self.set_size(ws.width, ws.height);
        }
        if let Some(mc) = msg.downcast_ref::<MouseClickMsg>() {
            if mc.0.button == MouseButton::Left {
                let (row, col) = self.position();
                let title_h = self.title_zone_height().unwrap_or(3);
                if mc.0.y == row + title_h {
                    for (tab, span) in self.tab_spans.iter().enumerate() {
                        if mc.0.x >= col + 3 + span[0] && mc.0.x < col + 3 + span[1] {
                            self.preserve_body_scroll = false;
                            self.tab = tab;
                            self.confirm_yolo = false;
                            break;
                        }
                    }
                }
                if let Some(target) = self.body_row_at(mc.0.x - col, mc.0.y - row) {
                    return self.click_row(target);
                }
            }
            return Cmd::none();
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(k);
            if !quit.is_none() {
                return quit;
            }
            let old_tab = self.tab;
            let old_selected = self.selected[self.tab];
            let manual_scroll = self.preserve_body_scroll;
            self.preserve_body_scroll = false;
            let before = self.body.scroll_offset();
            let mut cmd = self.handle_key(k);
            if manual_scroll || self.tab != old_tab || self.selected[self.tab] != old_selected {
                let _ = self.view();
                if self.body.scroll_offset() != before {
                    cmd = tea::batch(vec![cmd, self.body.reveal_scrollbar()]);
                }
            }
            return cmd;
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let width = self
            .base
            .compute_dialog_width(
                SETTINGS_WIDTH_PERCENT,
                SETTINGS_MIN_WIDTH,
                SETTINGS_MAX_WIDTH,
            )
            .min(self.base.width().max(8));
        let frame = styles::current()
            .dialog_style
            .clone()
            .padding(&[0, 2])
            .width(width.max(0) as usize);
        let inner = (width - frame.get_horizontal_frame_size() as i32).max(1);
        let mut height = self.base.height().min(SETTINGS_MAX_HEIGHT);
        if self.base.height() >= 28 {
            height = (self.base.height() - 2).min(SETTINGS_MAX_HEIGHT);
        }

        let tab_bar = self.render_tab_bar(inner);
        let mut header_builder = new_content(inner);
        header_builder
            .add_title("Settings")
            .add_space()
            .add_content(&tab_bar)
            .add_space();
        let header = header_builder.build();

        let pad = frame.get_padding();
        let vertical_frame_size = (frame.get_vertical_border_size() + pad[0] + pad[2]) as i32;
        let footer_max =
            (height - vertical_frame_size - lipgloss::height(&header) as i32 - 3).max(2) as usize;
        let footer = self.render_footer(inner, footer_max);
        let body_height = (height
            - vertical_frame_size
            - lipgloss::height(&header) as i32
            - lipgloss::height(&footer) as i32)
            .max(1) as usize;

        let controls_width = inner.clamp(0, SETTINGS_CONTROLS_WIDTH) as usize;
        self.body.set_size(controls_width, body_height);
        let body = self.render_body(self.body.content_width());
        let len = body.lines.len();
        self.body.set_content(body.lines, len);
        self.body.set_scroll_offset(self.body.scroll_offset());
        if !self.preserve_body_scroll {
            if self.selected[self.tab] == 0 && body.selected_end < self.body.visible_height() {
                self.body.ensure_range_visible(0, body.selected_end);
            } else {
                self.body
                    .ensure_range_visible(body.selected_start, body.selected_end);
            }
        }

        self.row_spans = body.row_spans;
        self.body_size = [controls_width as i32, body_height as i32];

        let mut preview = String::new();
        if self.show_visuals
            && self.tab == TAB_APPEARANCE
            && inner >= SETTINGS_CONTROLS_WIDTH + SETTINGS_PREVIEW_GAP as i32 + PREVIEW_MAX_WIDTH
        {
            let candidate = self.render_preview();
            if lipgloss::height(&candidate) <= body_height {
                preview = candidate;
            }
        }

        let render = |body_view_str: String| -> (String, i32) {
            let mut body_view = Style::default().height(body_height).render(&body_view_str);
            if !preview.is_empty() {
                let gap = " ".repeat(SETTINGS_PREVIEW_GAP);
                body_view = lipgloss::join_horizontal(Position::TOP, &[&body_view, &gap, &preview]);
            }
            let inset = centered_offset(inner, lipgloss::width(&body_view) as i32);
            let placed =
                lipgloss::place_horizontal(inner as usize, Position::Center, &body_view, " ", None);
            let joined = lipgloss::join_vertical(Position::Left, &[&header, &placed, &footer]);
            (frame.render(&joined), inset)
        };

        let (mut view, body_inset) = render(self.body.view());
        let (row, col) = self.base.center_dialog(&view);
        self.body_origin = [
            frame.get_border_left_size() as i32 + pad[3] as i32 + body_inset,
            frame.get_border_top_size() as i32 + pad[0] as i32 + lipgloss::height(&header) as i32,
        ];
        if self.body.set_position_and_reconcile_scrollbar(
            col + self.body_origin[0],
            row + self.body_origin[1],
        ) {
            (view, _) = render(self.body.view());
        }
        view
    }
}

impl Dialog for SettingsDialog {
    fn position(&mut self) -> (i32, i32) {
        let v = self.view();
        self.base.center_dialog(&v)
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.body)
    }

    fn title_zone_height(&mut self) -> Option<i32> {
        Some(3)
    }
}

#[cfg(test)]
#[path = "settings_test.rs"]
mod settings_test;

#[cfg(test)]
#[path = "settings_layout_test.rs"]
mod settings_layout_test;

#[cfg(test)]
#[path = "settings_compact_work_test.rs"]
mod settings_compact_work_test;
