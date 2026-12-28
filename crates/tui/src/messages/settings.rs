//! Port of `docker-agent/pkg/tui/messages/settings.go`.

use super::VisibleReplies;

/// Identifies where the session info sidebar is placed relative to the chat area (`SidebarPosition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarPosition {
    #[default]
    Right,
    Left,
    Top,
    Bottom,
}

impl SidebarPosition {
    pub fn as_str(self) -> &'static str {
        match self {
            SidebarPosition::Right => "right",
            SidebarPosition::Left => "left",
            SidebarPosition::Top => "top",
            SidebarPosition::Bottom => "bottom",
        }
    }

    /// Normalizes a raw position string, falling back to `Right` (`ParseSidebarPosition`).
    pub fn parse(raw: &str) -> Self {
        match raw {
            "left" => SidebarPosition::Left,
            "top" => SidebarPosition::Top,
            "bottom" => SidebarPosition::Bottom,
            _ => SidebarPosition::Right,
        }
    }
}

/// Identifies how much blank space separates sidebar sections (`SectionSpacing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SectionSpacing {
    #[default]
    Normal,
    Compact,
    Relaxed,
}

impl SectionSpacing {
    pub fn as_str(self) -> &'static str {
        match self {
            SectionSpacing::Normal => "normal",
            SectionSpacing::Compact => "compact",
            SectionSpacing::Relaxed => "relaxed",
        }
    }

    /// Normalizes a raw spacing string, falling back to `Normal` (`ParseSectionSpacing`).
    pub fn parse(raw: &str) -> Self {
        match raw {
            "compact" => SectionSpacing::Compact,
            "relaxed" => SectionSpacing::Relaxed,
            _ => SectionSpacing::Normal,
        }
    }

    /// Returns the number of blank lines rendered between sidebar sections (`BlankLines`).
    pub fn blank_lines(self) -> usize {
        match self {
            SectionSpacing::Compact => 1,
            SectionSpacing::Normal => 2,
            SectionSpacing::Relaxed => 3,
        }
    }
}

/// Identifies how the vertical sidebar's Agents section renders each agent (`SidebarInfoMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarInfoMode {
    #[default]
    Compact,
    Detailed,
}

impl SidebarInfoMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SidebarInfoMode::Compact => "compact",
            SidebarInfoMode::Detailed => "detailed",
        }
    }

    /// Normalizes a raw info mode string, falling back to `Compact` (`ParseSidebarInfoMode`).
    pub fn parse(raw: &str) -> Self {
        if raw == "detailed" {
            SidebarInfoMode::Detailed
        } else {
            SidebarInfoMode::Compact
        }
    }
}

/// User-customizable TUI layout (`LayoutSettings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LayoutSettings {
    pub sidebar_position: SidebarPosition,
    pub section_spacing: SectionSpacing,
    pub sidebar_info_mode: SidebarInfoMode,
    pub active_agents_only: bool,
    pub hide_session_path: bool,
    pub hide_usage: bool,
    pub hide_agents: bool,
    pub hide_tools: bool,
    pub show_plans: bool,
    pub hide_todos: bool,
}

/// What happens to a plain send while the agent is working (`SendMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SendMode {
    #[default]
    Steer,
    Queue,
}

impl SendMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SendMode::Steer => "steer",
            SendMode::Queue => "queue",
        }
    }

    /// Normalizes a raw send mode string, falling back to `Steer` (`ParseSendMode`).
    pub fn parse(raw: &str) -> Self {
        if raw == "queue" {
            SendMode::Queue
        } else {
            SendMode::Steer
        }
    }
}

/// How `Esc` interrupts a running stream (`InterruptMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InterruptMode {
    #[default]
    Always,
    DoubleTap,
    None,
}

impl InterruptMode {
    pub fn as_str(self) -> &'static str {
        match self {
            InterruptMode::Always => "always",
            InterruptMode::DoubleTap => "double-tap",
            InterruptMode::None => "none",
        }
    }

    /// Normalizes a raw interrupt mode string, falling back to `Always` (`ParseInterruptMode`).
    pub fn parse(raw: &str) -> Self {
        match raw {
            "double-tap" => InterruptMode::DoubleTap,
            "none" => InterruptMode::None,
            _ => InterruptMode::Always,
        }
    }
}

/// Persistent values managed by the settings dialog (`Preferences`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Preferences {
    pub layout: LayoutSettings,
    pub send_mode: SendMode,
    pub split_diff_view: bool,
    pub expand_thinking: bool,
    pub compact_work_log: bool,
    pub visible_replies: VisibleReplies,
    pub hide_tool_results: bool,
    pub sticky_user_message: bool,
    pub render_images: bool,
    pub show_banner: bool,
    pub hide_single_tab: bool,
    pub top_margin: bool,
    pub fade_scroll_edges: bool,
    pub yolo: bool,
    pub restore_tabs: bool,
    pub snapshot: bool,
    pub background_compaction: bool,
    pub background_compaction_threshold: i64,
    pub cache_stable_prompts: bool,
    pub warn_on_cache_miss: bool,
    pub lean: bool,
    pub tab_title_max_length: i64,
    pub keep_awake: bool,
    pub sound: bool,
    pub sound_threshold: i64,
    pub interrupt_confirmation: InterruptMode,
}

/// Opens the settings dialog (`OpenSettingsDialogMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OpenSettingsDialogMsg;

/// Applies layout settings live without persisting them (`PreviewLayoutMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewLayoutMsg {
    pub layout: LayoutSettings,
}

/// Applies the settings chosen in the dialog and persists them (`ApplySettingsMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplySettingsMsg {
    pub preferences: Preferences,
}

/// Restores the layout that was active before a preview (`CancelLayoutPreviewMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CancelLayoutPreviewMsg {
    pub original: LayoutSettings,
    pub original_visible_replies: VisibleReplies,
}

/// Applies a visible-replies policy live without persisting it (`PreviewVisibleRepliesMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewVisibleRepliesMsg {
    pub policy: VisibleReplies,
}

#[cfg(test)]
mod tests {
    use super::*;

    // TestLayoutSettingsDefaults
    #[test]
    fn layout_settings_defaults() {
        let layout = LayoutSettings::default();
        assert!(!layout.show_plans, "the Plans section must be hidden by default");
        assert!(
            !(layout.hide_session_path
                || layout.hide_usage
                || layout.hide_agents
                || layout.hide_tools
                || layout.hide_todos),
            "existing sidebar sections must remain visible by default"
        );
    }

    // TestParseSectionSpacing
    #[test]
    fn parse_section_spacing() {
        for (raw, want) in [
            ("", SectionSpacing::Normal),
            ("normal", SectionSpacing::Normal),
            ("compact", SectionSpacing::Compact),
            ("relaxed", SectionSpacing::Relaxed),
            ("bogus", SectionSpacing::Normal),
        ] {
            assert_eq!(SectionSpacing::parse(raw), want, "{raw:?}");
        }
    }

    // TestParseSidebarInfoMode
    #[test]
    fn parse_sidebar_info_mode() {
        for (raw, want) in [
            ("", SidebarInfoMode::Compact),
            ("compact", SidebarInfoMode::Compact),
            ("detailed", SidebarInfoMode::Detailed),
            ("bogus", SidebarInfoMode::Compact),
        ] {
            assert_eq!(SidebarInfoMode::parse(raw), want, "{raw:?}");
        }
    }

    // TestSectionSpacingBlankLines
    #[test]
    fn section_spacing_blank_lines() {
        for (spacing, want) in [
            (SectionSpacing::Compact, 1),
            (SectionSpacing::Normal, 2),
            (SectionSpacing::Relaxed, 3),
            (SectionSpacing::parse(""), 2),
            (SectionSpacing::parse("bogus"), 2),
        ] {
            assert_eq!(spacing.blank_lines(), want, "{spacing:?}");
        }
    }
}
