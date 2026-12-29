//! Port of `pkg/tui/styles`: theme colors, derived lipgloss styles and the
//! glamour/chroma configuration used by the markdown renderer.
//!
//! Go keeps colors and styles in package-level variables rebuilt by
//! `ApplyTheme`. Here they live in one immutable [`Styles`] snapshot that
//! [`apply_theme`] swaps atomically; read it with [`current`].

mod agent_colors;
mod auto_theme;
mod colorutil;
mod composite;
mod fade;
mod hooks;
mod theme;
mod theme_watcher;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

pub use agent_colors::*;
pub use auto_theme::*;
pub use colorutil::{
    blend_color, color_to_rgb, ensure_contrast, muted_contrast_fg, parse_hex_rgb, rgb_to_color, rgb_to_hex,
};
pub use composite::render_composite;
pub use fade::{current_fade_palette, FadePalette};
pub use hooks::{apply_theme_ref, on_theme_change};
pub use theme::*;
pub use theme_watcher::ThemeWatcher;

use crate::chroma::{self, TokenType};
use crate::glamour::{Chroma, StyleBlock, StyleCodeBlock, StyleConfig, StyleList, StylePrimitive, StyleTask};
use crate::lipgloss::{self, color, Color, Position, Style};
use colorutil::{best_foreground_hex, derive_emphasis_bg, raised_editor_color};

const DEFAULT_LIST_INDENT: u32 = 2;
const DEFAULT_MARGIN: u32 = 2;

pub const EDITOR_H_MARGIN: usize = 2;
/// Symmetric left/right padding used by `AppStyle` and `EditorStyle`.
pub const APP_PADDING: usize = 1;
/// Maximum time between clicks to register as a double-click.
pub const DOUBLE_CLICK_THRESHOLD: Duration = Duration::from_millis(400);
/// Marks thinking/reasoning state (single-width, no emoji variant).
pub const THINKING_GLYPH: &str = "✻";
/// Marks token-budget figures.
pub const TOKEN_GLYPH: &str = "◉";
pub const GAUGE_FILLED: &str = "▰";
pub const GAUGE_EMPTY: &str = "▱";

/// `compaction.DefaultThreshold`; duplicated because `pkg/compaction` lives
/// in the runtime crate, which the renderers must not depend on.
pub const COMPACTION_DEFAULT_THRESHOLD: f64 = 0.9;

/// Formats a context reading, preserving over-limit percentages.
pub fn context_percent(used: i64, limit: i64) -> String {
    if limit <= 0 {
        return String::new();
    }
    format!("{:.0}%", used as f64 / limit as f64 * 100.0)
}

/// Context-window fill relative to the auto-compaction threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextGaugeLevel {
    Normal,
    Warning,
    Critical,
}

const CONTEXT_GAUGE_WARNING_RATIO: f64 = 0.75;
const CONTEXT_GAUGE_CRITICAL_RATIO: f64 = 0.95;

/// Thresholds outside (0, 1] fall back to [`COMPACTION_DEFAULT_THRESHOLD`].
pub fn context_gauge_level_for(fill: f64, threshold: f64) -> ContextGaugeLevel {
    let threshold = if threshold > 0.0 && threshold <= 1.0 {
        threshold
    } else {
        COMPACTION_DEFAULT_THRESHOLD
    };
    if fill >= threshold * CONTEXT_GAUGE_CRITICAL_RATIO {
        ContextGaugeLevel::Critical
    } else if fill >= threshold * CONTEXT_GAUGE_WARNING_RATIO {
        ContextGaugeLevel::Warning
    } else {
        ContextGaugeLevel::Normal
    }
}

/// `textarea.Styles` / `textinput.Styles` subset.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct InputStyleState {
    pub base: Style,
    pub placeholder: Style,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct InputStyles {
    pub focused: InputStyleState,
    pub blurred: InputStyleState,
    pub cursor_color: Color,
}

/// Every color and derived style set by `ApplyTheme` (Go package vars).
#[derive(Debug, Clone, Default)]
pub struct Styles {
    // Colors
    pub background: Color,
    pub background_alt: Color,
    pub white: Color,
    pub moby_blue: Color,
    pub accent: Color,
    pub success: Color,
    pub error: Color,
    pub warning: Color,
    pub info: Color,
    pub highlight: Color,
    pub text_bright: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    pub text_muted_gray: Color,
    pub border_primary: Color,
    pub border_secondary: Color,
    pub border_muted: Color,
    pub border_warning: Color,
    pub diff_add_bg: Color,
    pub diff_remove_bg: Color,
    pub diff_add_fg: Color,
    pub diff_remove_fg: Color,
    pub diff_add_emph_bg: Color,
    pub diff_remove_emph_bg: Color,
    pub line_number: Color,
    pub separator: Color,
    pub selected: Color,
    pub selected_fg: Color,
    pub placeholder_color: Color,
    pub agent_badge_fg: Color,
    pub agent_badge_bg: Color,
    pub badge_purple: Color,
    pub badge_cyan: Color,
    pub badge_green: Color,
    pub error_strong: Color,
    pub error_dark: Color,
    pub faded_gray: Color,
    pub editor_bg: Color,
    pub tab_bg: Color,
    pub tab_primary_fg: Color,
    pub tab_accent_fg: Color,
    pub tab_active_bg: Color,
    pub tab_active_fg: Color,
    pub tab_inactive_fg: Color,
    pub tab_border: Color,

    // Base / text
    pub no_style: Style,
    pub base_style: Style,
    pub app_style: Style,
    pub highlight_white_style: Style,
    pub muted_style: Style,
    pub secondary_style: Style,
    pub bold_style: Style,
    pub fading_style: Style,
    // Status
    pub success_style: Style,
    pub error_style: Style,
    pub warning_style: Style,
    pub info_style: Style,
    pub active_style: Style,
    pub to_be_done_style: Style,
    pub in_progress_style: Style,
    pub completed_style: Style,
    pub center_style: Style,
    // Messages
    pub base_message_style: Style,
    pub user_message_style: Style,
    pub assistant_message_style: Style,
    pub welcome_message_style: Style,
    pub error_message_style: Style,
    pub selected_message_style: Style,
    pub selected_user_message_style: Style,
    pub sticky_user_message_style: Style,
    pub sticky_user_message_marker_style: Style,
    // Dialogs
    pub dialog_style: Style,
    pub dialog_warning_style: Style,
    pub dialog_title_style: Style,
    pub dialog_title_warning_style: Style,
    pub dialog_title_info_style: Style,
    pub dialog_content_style: Style,
    pub dialog_separator_style: Style,
    pub dialog_question_style: Style,
    pub dialog_options_style: Style,
    pub dialog_help_style: Style,
    pub tab_title_style: Style,
    pub tab_primary_style: Style,
    pub tab_style: Style,
    pub tab_accent_style: Style,
    // Palette
    pub palette_category_style: Style,
    pub palette_unselected_action_style: Style,
    pub palette_selected_action_style: Style,
    pub palette_unselected_desc_style: Style,
    pub palette_selected_desc_style: Style,
    pub badge_alloy_style: Style,
    pub badge_default_style: Style,
    pub badge_current_style: Style,
    pub starred_style: Style,
    pub unstarred_style: Style,
    // Diff
    pub diff_add_style: Style,
    pub diff_remove_style: Style,
    pub diff_unchanged_style: Style,
    pub diff_add_emph_style: Style,
    pub diff_remove_emph_style: Style,
    pub diff_add_gutter_style: Style,
    pub diff_remove_gutter_style: Style,
    pub diff_hunk_header_style: Style,
    pub line_number_style: Style,
    pub separator_style: Style,
    // Tools
    pub tool_message_style: Style,
    pub tool_error_message_style: Style,
    pub tool_name: Style,
    pub tool_name_error: Style,
    pub tool_name_dim: Style,
    pub tool_description: Style,
    pub tool_completed_icon: Style,
    pub tool_error_icon: Style,
    pub tool_pending_icon: Style,
    pub tool_call_args: Style,
    pub tool_call_result: Style,
    // Input
    pub input_style: InputStyles,
    pub dialog_input_style: InputStyles,
    pub editor_style: Style,
    pub suggestion_ghost_style: Style,
    pub suggestion_cursor_style: Style,
    pub attachment_banner_style: Style,
    pub attachment_badge_style: Style,
    pub attachment_size_style: Style,
    pub attachment_icon_style: Style,
    // Scrollbar / resize
    pub track_style: Style,
    pub thumb_style: Style,
    pub thumb_active_style: Style,
    pub resize_handle_style: Style,
    pub resize_handle_hover_style: Style,
    pub resize_handle_active_style: Style,
    // Notifications
    pub notification_style: Style,
    pub notification_info_style: Style,
    pub notification_warning_style: Style,
    pub notification_error_style: Style,
    // Completion
    pub completion_box_style: Style,
    pub completion_normal_style: Style,
    pub completion_selected_style: Style,
    pub completion_desc_style: Style,
    pub completion_selected_desc_style: Style,
    pub completion_no_results_style: Style,
    pub completion_disabled_style: Style,
    pub completion_disabled_selected_style: Style,
    pub completion_disabled_desc_style: Style,
    // Badges / selection / spinner
    pub agent_badge_style: Style,
    pub thinking_badge_style: Style,
    pub selection_style: Style,
    pub spinner_dots_accent_style: Style,
    pub spinner_dots_highlight_style: Style,
    pub spinner_text_brightest_style: Style,
    pub spinner_text_bright_style: Style,
    pub spinner_text_dim_style: Style,
    pub spinner_text_dimmest_style: Style,
    /// Spinner label styles in descending brightness (`CurrentSpinnerPalette`).
    pub spinner_palette: [Style; 4],

    /// The theme these values were built from.
    pub theme: Arc<Theme>,
}

impl Styles {
    /// Styled star indicator for the session browser and sidebar.
    pub fn star_indicator(&self, starred: bool) -> String {
        if starred {
            self.starred_style.render("★") + " "
        } else {
            self.unstarred_style.render("☆") + " "
        }
    }
}

static CURRENT: RwLock<Option<Arc<Styles>>> = RwLock::new(None);
static THEME_GENERATION: AtomicU64 = AtomicU64::new(0);

/// The styles of the currently applied theme. The default theme is applied
/// lazily on first use (Go applies it in `init`).
pub fn current() -> Arc<Styles> {
    if let Some(s) = CURRENT.read().unwrap().as_ref() {
        return s.clone();
    }
    apply_theme(None);
    CURRENT.read().unwrap().as_ref().unwrap().clone()
}

/// The currently applied theme, or the default if none was applied.
pub fn current_theme() -> Arc<Theme> {
    match CURRENT.read().unwrap().as_ref() {
        Some(s) => s.theme.clone(),
        None => Arc::new(default_theme()),
    }
}

/// Identifies the palette used by cached renders.
pub fn theme_generation() -> u64 {
    THEME_GENERATION.load(Ordering::SeqCst)
}

/// `CurrentSpinnerPalette`.
pub fn current_spinner_palette() -> [Style; 4] {
    current().spinner_palette.clone()
}

/// Applies `theme` (or the default) to all styles, rebuilds agent colors,
/// clears the composite cache and runs theme-change hooks.
pub fn apply_theme(theme: Option<Arc<Theme>>) {
    let theme = theme.unwrap_or_else(|| Arc::new(default_theme()));
    let styles = build_styles(theme);
    *CURRENT.write().unwrap() = Some(Arc::new(styles));
    invalidate_agent_color_cache();
    composite::clear_style_seq_cache();
    THEME_GENERATION.fetch_add(1, Ordering::SeqCst);
    hooks::run_theme_change_hooks();
}

fn build_styles(theme: Arc<Theme>) -> Styles {
    let c = &theme.colors;
    let mut s = Styles {
        background: color(&c.background),
        background_alt: color(&c.background_alt),
        white: color(&c.selected_fg),
        text_bright: color(&c.text_bright),
        text_primary: color(&c.text_primary),
        text_secondary: color(&c.text_secondary),
        text_muted: color(&c.accent_muted),
        text_muted_gray: color(&c.text_muted),
        accent: color(&c.accent),
        moby_blue: color(&c.brand),
        success: color(&c.success),
        error: color(&c.error),
        warning: color(&c.warning),
        info: color(&c.info),
        highlight: color(&c.highlight),
        border_primary: color(&c.accent),
        border_secondary: color(&c.border_secondary),
        border_muted: color(&c.background_alt),
        border_warning: color(&c.warning),
        diff_add_bg: color(&c.diff_add_bg),
        diff_remove_bg: color(&c.diff_remove_bg),
        diff_add_fg: color(&c.success),
        diff_remove_fg: color(&c.error),
        diff_add_emph_bg: derive_emphasis_bg(&c.diff_add_bg),
        diff_remove_emph_bg: derive_emphasis_bg(&c.diff_remove_bg),
        line_number: color(&c.line_number),
        separator: color(&c.separator),
        selected: color(&c.selected),
        selected_fg: color(&c.text_primary),
        placeholder_color: color(&c.placeholder),
        agent_badge_bg: color(&c.brand),
        agent_badge_fg: color(&best_foreground_hex(
            &c.brand,
            &[&c.text_bright, &c.background, "#000000", "#ffffff"],
        )),
        badge_purple: color(&c.badge_accent),
        badge_cyan: color(&c.badge_info),
        badge_green: color(&c.badge_success),
        error_strong: color(&c.error_strong),
        error_dark: color(&c.error_dark),
        faded_gray: color(&c.text_faint),
        tab_bg: color(&c.tab_bg),
        tab_primary_fg: color(&c.text_muted),
        tab_accent_fg: color(&c.highlight),
        editor_bg: raised_editor_color(c),
        tab_active_fg: color(&c.tab_active_fg),
        tab_inactive_fg: color(&c.tab_inactive_fg),
        tab_border: color(&c.tab_border),
        theme: theme.clone(),
        ..Styles::default()
    };
    s.tab_active_bg = s.editor_bg;
    rebuild_styles(&mut s);
    s
}

fn rebuild_styles(s: &mut Styles) {
    let theme = s.theme.clone();
    let n = lipgloss::new_style;
    let base = n().foreground(s.text_primary);
    s.no_style = n();
    s.base_style = base.clone();
    s.app_style = base.clone().padding(&[0, APP_PADDING, 0, APP_PADDING]);

    s.highlight_white_style = base.clone().foreground(s.text_bright).bold(true);
    s.muted_style = base.clone().foreground(s.text_muted_gray);
    s.secondary_style = base.clone().foreground(s.text_secondary);
    s.bold_style = base.clone().bold(true);
    s.fading_style = n().foreground(s.faded_gray);

    s.success_style = base.clone().foreground(s.success);
    s.error_style = base.clone().foreground(s.error);
    s.warning_style = base.clone().foreground(s.warning);
    s.info_style = base.clone().foreground(s.info);
    s.active_style = base.clone().foreground(s.success);
    s.to_be_done_style = base.clone().foreground(s.text_primary);
    s.in_progress_style = base.clone().foreground(s.highlight);
    s.completed_style = base.clone().foreground(s.text_muted_gray);

    s.center_style = base.clone().align(&[Position::Center, Position::Center]);

    s.base_message_style = base
        .clone()
        .padding(&[1, 1])
        .border_left(true)
        .border_style(lipgloss::hidden_border())
        .border_foreground(&[s.border_primary]);
    s.user_message_style = s
        .base_message_style
        .clone()
        .border_style(lipgloss::thick_border())
        .border_foreground(&[s.border_primary])
        .foreground(s.text_primary)
        .background(s.background_alt)
        .bold(true);
    s.sticky_user_message_style = base
        .clone()
        .foreground(s.text_secondary)
        .background(s.background_alt)
        .italic(true);
    s.sticky_user_message_marker_style = base
        .clone()
        .foreground(s.accent)
        .background(s.background_alt)
        .bold(true);
    s.assistant_message_style = s.base_message_style.clone().padding(&[0, 1]);
    s.welcome_message_style = s
        .base_message_style
        .clone()
        .border_style(lipgloss::double_border())
        .bold(true);
    s.error_message_style = s
        .base_message_style
        .clone()
        .border_style(lipgloss::thick_border())
        .foreground(s.error);
    s.selected_message_style = s
        .assistant_message_style
        .clone()
        .border_style(lipgloss::normal_border())
        .border_foreground(&[s.success]);
    s.selected_user_message_style = s
        .user_message_style
        .clone()
        .border_style(lipgloss::thick_border())
        .border_foreground(&[s.success]);

    let dialog = |border_fg: Color| {
        base.clone()
            .border(lipgloss::rounded_border(), &[])
            .border_foreground(&[border_fg])
            .foreground(s.text_primary)
            .padding(&[1, 2])
            .align(&[Position::Left])
    };
    s.dialog_style = dialog(s.border_secondary);
    s.dialog_warning_style = dialog(s.border_warning);
    let title = |fg: Color| base.clone().bold(true).foreground(fg).align(&[Position::Center]);
    s.dialog_title_style = title(s.text_secondary);
    s.dialog_title_warning_style = title(s.warning);
    s.dialog_title_info_style = title(s.info);
    s.dialog_content_style = base.clone().foreground(s.text_primary);
    s.dialog_separator_style = base.clone().foreground(s.border_muted);
    s.dialog_question_style = title(s.text_primary);
    s.dialog_options_style = base.clone().foreground(s.text_muted).align(&[Position::Center]);
    s.dialog_help_style = base.clone().foreground(s.text_muted).italic(true);

    s.tab_title_style = base.clone().foreground(s.tab_primary_fg);
    s.tab_primary_style = base.clone().foreground(s.text_primary);
    s.tab_style = s.tab_primary_style.clone().padding(&[1, 0]);
    s.tab_accent_style = base.clone().foreground(s.tab_accent_fg);

    s.palette_category_style = base.clone().bold(true).foreground(s.text_bright).margin_top(1);
    s.palette_unselected_action_style = base.clone().foreground(s.text_primary).bold(true);
    s.palette_selected_action_style = s
        .palette_unselected_action_style
        .clone()
        .background(s.moby_blue)
        .foreground(s.white);
    s.palette_unselected_desc_style = base.clone().foreground(s.text_secondary);
    s.palette_selected_desc_style = s
        .palette_unselected_desc_style
        .clone()
        .background(s.moby_blue)
        .foreground(s.white);

    s.badge_alloy_style = base.clone().foreground(s.badge_purple);
    s.badge_default_style = base.clone().foreground(s.badge_cyan);
    s.badge_current_style = base.clone().foreground(s.badge_green);
    s.starred_style = base.clone().foreground(s.success);
    s.unstarred_style = base.clone().foreground(s.text_muted);

    s.diff_add_style = base.clone().background(s.diff_add_bg).foreground(s.diff_add_fg);
    s.diff_remove_style = base.clone().background(s.diff_remove_bg).foreground(s.diff_remove_fg);
    s.diff_unchanged_style = base.clone().background(s.background_alt);
    s.diff_add_emph_style = base.clone().background(s.diff_add_emph_bg).foreground(s.diff_add_fg);
    s.diff_remove_emph_style = base
        .clone()
        .background(s.diff_remove_emph_bg)
        .foreground(s.diff_remove_fg);
    s.diff_add_gutter_style = base.clone().foreground(s.line_number).background(s.diff_add_bg);
    s.diff_remove_gutter_style = base.clone().foreground(s.line_number).background(s.diff_remove_bg);
    s.diff_hunk_header_style = base.clone().foreground(s.line_number).background(s.background_alt);
    s.line_number_style = base.clone().foreground(s.line_number).background(s.background_alt);
    s.separator_style = base.clone().foreground(s.separator).background(s.background_alt);

    s.tool_message_style = base.clone().foreground(s.text_muted_gray);
    s.tool_error_message_style = base.clone().foreground(s.error_strong);
    s.tool_name = s
        .tool_message_style
        .clone()
        .foreground(s.text_muted_gray)
        .padding(&[0, 1]);
    s.tool_name_error = s
        .tool_name
        .clone()
        .foreground(s.error_strong)
        .background(s.error_dark);
    s.tool_name_dim = s
        .tool_message_style
        .clone()
        .foreground(s.text_muted_gray)
        .italic(true);
    s.tool_description = s.tool_message_style.clone().foreground(s.text_primary);
    s.tool_completed_icon = base.clone().margin_left(2).foreground(s.text_muted_gray);
    s.tool_error_icon = s.tool_completed_icon.clone().background(s.error_strong);
    s.tool_pending_icon = s.tool_completed_icon.clone().background(s.warning);
    s.tool_call_args = s.tool_message_style.clone().padding(&[0, 0, 0, 2]);
    s.tool_call_result = s.tool_message_style.clone().padding(&[0, 0, 0, 2]);

    let state = InputStyleState {
        base: base.clone(),
        placeholder: base.clone().foreground(s.placeholder_color),
    };
    s.input_style = InputStyles {
        focused: state.clone(),
        blurred: state.clone(),
        cursor_color: s.accent,
    };
    s.dialog_input_style = s.input_style.clone();

    s.editor_style = base
        .clone()
        .margin(&[0, EDITOR_H_MARGIN])
        .padding(&[1, APP_PADDING])
        .background(s.editor_bg);
    let ghost = color(&theme.colors.suggestion_ghost);
    s.suggestion_ghost_style = base
        .clone()
        .foreground(ensure_contrast(ghost, s.editor_bg))
        .background(s.editor_bg);
    s.suggestion_cursor_style = base.clone().background(s.accent).foreground(ghost);

    s.attachment_banner_style = base.clone().foreground(s.text_secondary);
    s.attachment_badge_style = base.clone().foreground(s.info).bold(true);
    s.attachment_size_style = base.clone().foreground(s.text_muted).italic(true);
    s.attachment_icon_style = base.clone().foreground(s.info);

    s.track_style = n().foreground(s.border_secondary);
    s.thumb_style = n().foreground(s.info).background(s.background_alt);
    s.thumb_active_style = n().foreground(s.text_bright).background(s.background_alt);

    s.resize_handle_style = base.clone().foreground(s.border_secondary);
    s.resize_handle_hover_style = base.clone().foreground(s.info).bold(true);
    s.resize_handle_active_style = base.clone().foreground(s.text_bright).bold(true);

    let notification = |fg: Color| {
        base.clone()
            .border(lipgloss::rounded_border(), &[])
            .border_foreground(&[fg])
            .padding(&[0, 3, 0, 1])
    };
    s.notification_style = notification(s.success);
    s.notification_info_style = notification(s.info);
    s.notification_warning_style = notification(s.warning);
    s.notification_error_style = notification(s.error);

    s.completion_box_style = base
        .clone()
        .border(lipgloss::rounded_border(), &[])
        .border_foreground(&[s.border_secondary])
        .padding(&[0, 1]);
    s.completion_normal_style = base.clone().foreground(s.text_primary).bold(true);
    s.completion_selected_style = s
        .completion_normal_style
        .clone()
        .foreground(s.white)
        .background(s.moby_blue);
    s.completion_desc_style = base.clone().foreground(s.text_secondary);
    s.completion_selected_desc_style = s
        .completion_desc_style
        .clone()
        .foreground(s.white)
        .background(s.moby_blue);
    s.completion_no_results_style = base
        .clone()
        .foreground(s.text_muted)
        .italic(true)
        .align(&[Position::Center]);
    s.completion_disabled_style = base.clone().foreground(s.text_muted).italic(true);
    s.completion_disabled_selected_style = s.completion_disabled_style.clone().underline(true);
    s.completion_disabled_desc_style = s.completion_disabled_style.clone();

    s.agent_badge_style = base
        .clone()
        .foreground(s.agent_badge_fg)
        .background(s.agent_badge_bg)
        .padding(&[0, 1]);
    s.thinking_badge_style = base.clone().foreground(s.text_muted).bold(true).italic(true);
    s.selection_style = base.clone().background(s.selected).foreground(s.selected_fg);

    s.spinner_dots_accent_style = base.clone().foreground(s.accent);
    s.spinner_dots_highlight_style = base.clone().foreground(s.tab_accent_fg);
    s.spinner_text_brightest_style = base.clone().foreground(color(&theme.colors.spinner_brightest));
    s.spinner_text_bright_style = base.clone().foreground(color(&theme.colors.spinner_bright));
    s.spinner_text_dim_style = base.clone().foreground(color(&theme.colors.spinner_dim));
    s.spinner_text_dimmest_style = base.clone().foreground(s.accent);
    s.spinner_palette = [
        s.spinner_text_brightest_style.clone(),
        s.spinner_text_bright_style.clone(),
        s.spinner_text_dim_style.clone(),
        s.spinner_text_dimmest_style.clone(),
    ];
}

fn to_chroma(style: &StylePrimitive) -> String {
    let mut s = Vec::new();
    if let Some(c) = &style.color {
        s.push(c.clone());
    }
    if let Some(bg) = &style.background_color {
        s.push(format!("bg:{bg}"));
    }
    if style.italic == Some(true) {
        s.push("italic".into());
    }
    if style.bold == Some(true) {
        s.push("bold".into());
    }
    if style.underline == Some(true) {
        s.push("underline".into());
    }
    s.join(" ")
}

/// Token → chroma entry string (Go `getChromaTheme`).
pub fn chroma_theme() -> Vec<(TokenType, String)> {
    let md = markdown_style().code_block;
    let ch = md.chroma.unwrap_or_default();
    vec![
        (TokenType::Text, to_chroma(&ch.text)),
        (TokenType::Error, to_chroma(&ch.error)),
        (TokenType::Comment, to_chroma(&ch.comment)),
        (TokenType::CommentPreproc, to_chroma(&ch.comment_preproc)),
        (TokenType::Keyword, to_chroma(&ch.keyword)),
        (TokenType::KeywordReserved, to_chroma(&ch.keyword_reserved)),
        (TokenType::KeywordNamespace, to_chroma(&ch.keyword_namespace)),
        (TokenType::KeywordType, to_chroma(&ch.keyword_type)),
        (TokenType::Operator, to_chroma(&ch.operator)),
        (TokenType::Punctuation, to_chroma(&ch.punctuation)),
        (TokenType::Name, to_chroma(&ch.name)),
        (TokenType::NameBuiltin, to_chroma(&ch.name_builtin)),
        (TokenType::NameTag, to_chroma(&ch.name_tag)),
        (TokenType::NameAttribute, to_chroma(&ch.name_attribute)),
        (TokenType::NameClass, to_chroma(&ch.name_class)),
        (TokenType::NameDecorator, to_chroma(&ch.name_decorator)),
        (TokenType::NameFunction, to_chroma(&ch.name_function)),
        (TokenType::LiteralNumber, to_chroma(&ch.literal_number)),
        (TokenType::LiteralString, to_chroma(&ch.literal_string)),
        (TokenType::LiteralStringEscape, to_chroma(&ch.literal_string_escape)),
        (TokenType::GenericDeleted, to_chroma(&ch.generic_deleted)),
        (TokenType::GenericEmph, to_chroma(&ch.generic_emph)),
        (TokenType::GenericInserted, to_chroma(&ch.generic_inserted)),
        (TokenType::GenericStrong, to_chroma(&ch.generic_strong)),
        (TokenType::GenericSubheading, to_chroma(&ch.generic_subheading)),
        (TokenType::Background, to_chroma(&ch.background)),
    ]
}

/// `ChromaStyle`: panics on invalid theme colors, like Go.
pub fn chroma_style() -> chroma::Style {
    chroma::Style::new("cagent", &chroma_theme()).unwrap_or_else(|e| panic!("{e}"))
}

fn or(v: &str, fallback: &str) -> String {
    if v.is_empty() {
        fallback.to_string()
    } else {
        v.to_string()
    }
}

fn prim(color: Option<&str>) -> StylePrimitive {
    StylePrimitive {
        color: color.map(str::to_string),
        ..Default::default()
    }
}

/// The glamour style configuration derived from the current theme.
pub fn markdown_style() -> StyleConfig {
    let theme = current_theme();
    let md = &theme.markdown;
    let ch = &theme.chroma;
    let colors = &theme.colors;

    let heading = or(&md.heading, &colors.accent);
    let link = or(&md.link, &colors.accent);
    let strong = or(&md.strong, &colors.text_primary);
    let code = or(&md.code, &colors.text_primary);
    let code_bg = or(&md.code_bg, &colors.background_alt);
    let blockquote = or(&md.blockquote, &colors.text_secondary);
    let list = or(&md.list, &colors.text_primary);
    let hr = or(&md.hr, &colors.border_secondary);
    let text = colors.text_primary.clone();
    let text_secondary = colors.text_secondary.clone();

    let d = default_theme().chroma;
    let c = |v: &str, def: &str| Some(or(v, def));
    let chroma_success = or(&ch.success, &colors.success);
    let chroma_error_fg = or(&ch.error_fg, &d.error_fg);

    let heading_block = |prefix: &str, bold: bool| StyleBlock {
        primitive: StylePrimitive {
            prefix: prefix.to_string(),
            color: Some(heading.clone()),
            bold: bold.then_some(true),
            ..Default::default()
        },
        ..Default::default()
    };

    StyleConfig {
        document: StyleBlock {
            primitive: prim(Some(&text)),
            margin: Some(0),
            ..Default::default()
        },
        block_quote: StyleBlock {
            primitive: prim(Some(&blockquote)),
            indent: Some(1),
            ..Default::default()
        },
        list: StyleList {
            block: StyleBlock {
                primitive: prim(Some(&list)),
                ..Default::default()
            },
            level_indent: DEFAULT_LIST_INDENT,
        },
        heading: StyleBlock {
            primitive: StylePrimitive {
                block_suffix: "\n".into(),
                color: Some(heading.clone()),
                bold: Some(true),
                ..Default::default()
            },
            ..Default::default()
        },
        h1: heading_block("## ", true),
        h2: heading_block("## ", false),
        h3: heading_block("### ", false),
        h4: heading_block("#### ", false),
        h5: heading_block("##### ", false),
        h6: heading_block("###### ", false),
        strikethrough: StylePrimitive {
            crossed_out: Some(true),
            ..Default::default()
        },
        emph: StylePrimitive {
            italic: Some(true),
            ..Default::default()
        },
        strong: StylePrimitive {
            color: Some(strong),
            bold: Some(true),
            ..Default::default()
        },
        horizontal_rule: StylePrimitive {
            color: Some(hr),
            format: "\n--------\n".into(),
            ..Default::default()
        },
        item: StylePrimitive {
            block_prefix: "• ".into(),
            ..Default::default()
        },
        enumeration: StylePrimitive {
            block_prefix: ". ".into(),
            ..Default::default()
        },
        task: StyleTask {
            ticked: "[✓] ".into(),
            unticked: "[ ] ".into(),
            ..Default::default()
        },
        link: StylePrimitive {
            color: Some(link.clone()),
            underline: Some(true),
            ..Default::default()
        },
        link_text: StylePrimitive {
            color: Some(link.clone()),
            bold: Some(true),
            ..Default::default()
        },
        image: StylePrimitive {
            color: Some(link),
            underline: Some(true),
            ..Default::default()
        },
        image_text: StylePrimitive {
            color: Some(text_secondary.clone()),
            format: "Image: {{.text}} →".into(),
            ..Default::default()
        },
        code: StyleBlock {
            primitive: StylePrimitive {
                prefix: " ".into(),
                suffix: " ".into(),
                color: Some(code),
                background_color: Some(code_bg.clone()),
                ..Default::default()
            },
            ..Default::default()
        },
        code_block: StyleCodeBlock {
            block: StyleBlock {
                primitive: StylePrimitive {
                    color: Some(text_secondary),
                    background_color: Some(code_bg),
                    ..Default::default()
                },
                margin: Some(DEFAULT_MARGIN),
                ..Default::default()
            },
            theme: "monokai".into(),
            chroma: Some(Chroma {
                text: prim(Some(&text)),
                error: StylePrimitive {
                    color: Some(chroma_error_fg.clone()),
                    background_color: c(&ch.error_bg, &d.error_bg),
                    ..Default::default()
                },
                comment: prim(c(&ch.comment, &d.comment).as_deref()),
                comment_preproc: prim(c(&ch.comment_preproc, &d.comment_preproc).as_deref()),
                keyword: prim(c(&ch.keyword, &d.keyword).as_deref()),
                keyword_reserved: prim(c(&ch.keyword_reserved, &d.keyword_reserved).as_deref()),
                keyword_namespace: prim(c(&ch.keyword_namespace, &d.keyword_namespace).as_deref()),
                keyword_type: prim(c(&ch.keyword_type, &d.keyword_type).as_deref()),
                operator: prim(c(&ch.operator, &d.operator).as_deref()),
                punctuation: prim(c(&ch.punctuation, &d.punctuation).as_deref()),
                name: prim(Some(&text)),
                name_builtin: prim(c(&ch.name_builtin, &d.name_builtin).as_deref()),
                name_tag: prim(c(&ch.name_tag, &d.name_tag).as_deref()),
                name_attribute: prim(c(&ch.name_attribute, &d.name_attribute).as_deref()),
                name_class: StylePrimitive {
                    color: Some(chroma_error_fg),
                    underline: Some(true),
                    bold: Some(true),
                    ..Default::default()
                },
                name_decorator: prim(c(&ch.name_decorator, &d.name_decorator).as_deref()),
                name_function: prim(Some(&chroma_success)),
                literal_number: prim(c(&ch.literal_number, &d.literal_number).as_deref()),
                literal_string: prim(c(&ch.literal_string, &d.literal_string).as_deref()),
                literal_string_escape: prim(c(&ch.literal_string_escape, &d.literal_string_escape).as_deref()),
                generic_deleted: prim(c(&ch.generic_deleted, &d.generic_deleted).as_deref()),
                generic_emph: StylePrimitive {
                    italic: Some(true),
                    ..Default::default()
                },
                generic_inserted: prim(Some(&chroma_success)),
                generic_strong: StylePrimitive {
                    bold: Some(true),
                    ..Default::default()
                },
                generic_subheading: prim(c(&ch.generic_subheading, &d.generic_subheading).as_deref()),
                background: StylePrimitive {
                    background_color: Some(or(&ch.background, &colors.background_alt)),
                    ..Default::default()
                },
            }),
        },
        table: StyleBlock::default(),
        definition_description: StylePrimitive {
            block_prefix: "\n🠶 ".into(),
            ..Default::default()
        },
    }
}

/// Serializes tests that read or mutate the process-global theme.
#[doc(hidden)]
pub fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests;
