//! Port of `docker-agent/pkg/tui/messages/theme.go`.

/// Opens the theme picker dialog (`OpenThemePickerMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OpenThemePickerMsg;

/// Applies the specified theme (`ChangeThemeMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeThemeMsg {
    pub theme_ref: String,
}

/// Previews a theme without committing (`ThemePreviewMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemePreviewMsg {
    pub theme_ref: String,
    pub original_ref: String,
}

/// Cancels theme preview and restores original (`ThemeCancelPreviewMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeCancelPreviewMsg {
    pub original_ref: String,
}

/// Notifies components that the theme has changed (`ThemeChangedMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ThemeChangedMsg;

/// Notifies TUI that the theme file was modified on disk (`ThemeFileChangedMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeFileChangedMsg {
    pub theme_ref: String,
}
